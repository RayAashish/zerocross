use crate::EngineError;
use memmap2::Mmap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Canonical in-memory and memory-mapped audio source storing interleaved stereo f32 PCM
/// at the source's native sample rate.
pub struct MmapSource {
    pub id: u64,
    pub name: String,
    pub sample_rate: u32,
    pub original_channels: u16,
    pub total_frames: u64,
    pub cache_path: PathBuf,
    pub used_platform_fallback: bool,
    mmap: Mmap,
}

impl MmapSource {
    /// Returns a zero-copy view over the interleaved stereo f32 samples (`len == total_frames * 2`).
    #[inline]
    pub fn samples_f32(&self) -> &[f32] {
        let byte_len = (self.total_frames as usize) * 2 * std::mem::size_of::<f32>();
        let bytes = &self.mmap[..byte_len.min(self.mmap.len())];
        let ptr = bytes.as_ptr();
        debug_assert!((ptr as usize) % std::mem::align_of::<f32>() == 0);
        let f32_len = bytes.len() / std::mem::size_of::<f32>();
        // SAFETY: memmap2 maps OS pages (4096+ byte aligned), file was written with valid f32
        // values and total_frames * 2 * 4 <= mmap.len().
        unsafe { std::slice::from_raw_parts(ptr as *const f32, f32_len) }
    }

    #[inline]
    pub fn read_frame(&self, frame_idx: u64) -> (f32, f32) {
        if frame_idx >= self.total_frames {
            return (0.0, 0.0);
        }
        let samples = self.samples_f32();
        let idx = (frame_idx as usize) * 2;
        if idx + 1 < samples.len() {
            (samples[idx], samples[idx + 1])
        } else {
            (0.0, 0.0)
        }
    }

    /// Reads mono-collapsed sample `(L + R) * 0.5` at `frame_idx`.
    #[inline]
    pub fn read_mono(&self, frame_idx: u64) -> f32 {
        let (l, r) = self.read_frame(frame_idx);
        0.5 * (l + r)
    }

    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.total_frames * 1000) / self.sample_rate as u64
    }

    /// Opens an existing canonical raw interleaved stereo f32 file via memmap2.
    pub fn from_raw_stereo_f32_file(
        raw_path: PathBuf,
        source_id: u64,
        name: String,
        sample_rate: u32,
        original_channels: u16,
        used_platform_fallback: bool,
    ) -> Result<Arc<Self>, EngineError> {
        let file = File::open(&raw_path).map_err(|e| EngineError::Io {
            msg: format!("Failed opening cache file {}: {}", raw_path.display(), e),
        })?;
        let meta = file.metadata().map_err(|e| EngineError::Io {
            msg: format!("Failed reading cache metadata: {}", e),
        })?;
        let total_frames = meta.len() / 8;
        if total_frames == 0 {
            return Err(EngineError::Decode {
                msg: "Decoded audio contains 0 frames".to_string(),
            });
        }
        // SAFETY: file is read-only temporary cache owned by the app session.
        let mmap = unsafe { Mmap::map(&file) }.map_err(|e| EngineError::Io {
            msg: format!("mmap failed on {}: {}", raw_path.display(), e),
        })?;
        Ok(Arc::new(Self {
            id: source_id,
            name,
            sample_rate,
            original_channels,
            total_frames,
            cache_path: raw_path,
            used_platform_fallback,
            mmap,
        }))
    }

    /// Writes a stereo interleaved f32 buffer to the mmap cache directory and maps it.
    pub fn create_from_stereo_samples(
        cache_dir: &Path,
        source_id: u64,
        name: impl Into<String>,
        sample_rate: u32,
        stereo_interleaved: &[f32],
    ) -> Result<Arc<Self>, EngineError> {
        std::fs::create_dir_all(cache_dir).map_err(|e| EngineError::Io {
            msg: format!("Failed creating cache dir: {}", e),
        })?;
        let raw_path = cache_dir.join(format!("source_{}.f32", source_id));
        {
            let file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&raw_path)
                .map_err(|e| EngineError::Io {
                    msg: format!("Failed creating cache file: {}", e),
                })?;
            let mut writer = BufWriter::with_capacity(256 * 1024, file);
            for &s in stereo_interleaved {
                writer.write_all(&s.to_ne_bytes()).map_err(|e| EngineError::Io {
                    msg: format!("Write error: {}", e),
                })?;
            }
            writer.flush().map_err(|e| EngineError::Io {
                msg: format!("Flush error: {}", e),
            })?;
        }
        Self::from_raw_stereo_f32_file(raw_path, source_id, name.into(), sample_rate, 2, false)
    }
}

/// Decodes an audio file using Symphonia into a canonical interleaved stereo f32 mmap cache file.
/// Returns `EngineError::NeedsPlatformFallback` when the container/codec requires Android MediaCodec.
pub fn decode_with_symphonia_to_mmap(
    input_path: &Path,
    cache_dir: &Path,
    source_id: u64,
    display_name: &str,
) -> Result<Arc<MmapSource>, EngineError> {
    std::fs::create_dir_all(cache_dir).map_err(|e| EngineError::Io {
        msg: format!("Failed creating cache directory: {}", e),
    })?;

    let file = File::open(input_path).map_err(|e| EngineError::Io {
        msg: format!("Failed opening input file {}: {}", input_path.display(), e),
    })?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = input_path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| EngineError::NeedsPlatformFallback {
            msg: format!("Symphonia probe unsupported: {}", e),
        })?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| EngineError::NeedsPlatformFallback {
            msg: "No supported audio track found by Symphonia".to_string(),
        })?;

    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(48_000);
    let orig_channels = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(2);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| EngineError::NeedsPlatformFallback {
            msg: format!("Symphonia codec unsupported: {}", e),
        })?;

    let raw_path = cache_dir.join(format!("source_{}.f32", source_id));
    let out_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&raw_path)
        .map_err(|e| EngineError::Io {
            msg: format!("Failed creating mmap cache file: {}", e),
        })?;

    let mut writer = BufWriter::with_capacity(512 * 1024, out_file);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut detected_sr = sample_rate;
    let mut detected_ch = orig_channels;
    let mut total_frames: u64 = 0;

    loop {
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                if total_frames > 0 {
                    log::warn!("Symphonia packet warning after {} frames: {}", total_frames, e);
                    break;
                }
                return Err(EngineError::NeedsPlatformFallback {
                    msg: format!("Symphonia demux error: {}", e),
                });
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                detected_sr = spec.rate;
                let ch_count = spec.channels.count().max(1);
                detected_ch = ch_count as u16;
                let frame_count = decoded.frames();
                if frame_count == 0 {
                    continue;
                }

                let buf = match &mut sample_buf {
                    Some(b) if b.capacity() >= frame_count * ch_count => b,
                    _ => {
                        sample_buf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                        sample_buf.as_mut().unwrap()
                    }
                };
                buf.copy_interleaved_ref(decoded);
                let interleaved = buf.samples();

                for f in 0..frame_count {
                    let base = f * ch_count;
                    let (l, r) = match ch_count {
                        1 => {
                            let m = interleaved[base];
                            (m, m)
                        }
                        2 => (interleaved[base], interleaved[base + 1]),
                        _ => {
                            // Downmix multi-channel (e.g. 5.1) cleanly into stereo
                            let mut sum_l = interleaved[base];
                            let mut sum_r = interleaved[base + 1];
                            if ch_count >= 3 {
                                let center = interleaved[base + 2] * 0.7071;
                                sum_l += center;
                                sum_r += center;
                            }
                            (sum_l.clamp(-1.5, 1.5), sum_r.clamp(-1.5, 1.5))
                        }
                    };
                    writer
                        .write_all(&l.to_ne_bytes())
                        .and_then(|_| writer.write_all(&r.to_ne_bytes()))
                        .map_err(|e| EngineError::Io {
                            msg: format!("Failed writing mmap PCM cache: {}", e),
                        })?;
                }
                total_frames += frame_count as u64;
            }
            Err(SymphoniaError::DecodeError(err)) => {
                log::warn!("Skipping corrupt audio packet: {}", err);
                continue;
            }
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => {
                if total_frames > 0 {
                    break;
                }
                return Err(EngineError::NeedsPlatformFallback {
                    msg: format!("Symphonia decode failed: {}", e),
                });
            }
        }
    }

    writer.flush().map_err(|e| EngineError::Io {
        msg: format!("Flush error on mmap cache: {}", e),
    })?;
    drop(writer);

    if total_frames == 0 {
        return Err(EngineError::NeedsPlatformFallback {
            msg: "Symphonia decoded 0 frames; trying platform MediaCodec fallback".to_string(),
        });
    }

    MmapSource::from_raw_stereo_f32_file(
        raw_path,
        source_id,
        display_name.to_string(),
        detected_sr,
        detected_ch,
        false,
    )
}
