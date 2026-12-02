use crate::cache::MmapSource;
use crate::dsp::lufs::{
    measure_integrated_lufs_and_true_peak, normalize_buffer_to_lufs, LufsTarget,
};
use crate::dsp::rack::{AtomicFxParams, FxRackProcessor};
use crate::edl::EdlState;
use crate::engine::renderer::sample_edl_frame;
use crate::EngineError;
use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::error::Verify;
use rayon::prelude::*;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ExportFormat {
    Wav16,
    Wav24,
    Wav32Float,
    Flac16,
    Flac24,
    AacM4aRawF32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ExportConfig {
    pub format: ExportFormat,
    pub target_sample_rate: u32,
    pub lufs_target: LufsTarget,
    pub true_peak_ceiling_db: f32,
    pub apply_fx_rack: bool,
    pub output_path: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ExportResult {
    pub output_path: String,
    pub rendered_frames: u64,
    pub sample_rate: u32,
    pub render_time_ms: u64,
    pub realtime_speedup: f32,
    pub measured_lufs: f32,
    pub measured_true_peak_db: f32,
}

/// Renders the EDL in parallel via Rayon, applies FX rack + EBU R128 LUFS normalization
/// + Rubato sinc resampling, and writes WAV / FLAC / AAC-staging PCM.
pub fn run_offline_export(
    edl: &EdlState,
    sources: &HashMap<u64, Arc<MmapSource>>,
    fx_params: &AtomicFxParams,
    cfg: &ExportConfig,
    progress_bp: &AtomicU32,
    cancel_flag: &AtomicBool,
) -> Result<ExportResult, EngineError> {
    let t0 = Instant::now();
    progress_bp.store(0, Ordering::Release);
    cancel_flag.store(false, Ordering::Release);

    let total_frames = edl.total_timeline_samples() as usize;
    if total_frames == 0 {
        return Err(EngineError::Export {
            msg: "Timeline is empty; nothing to export".to_string(),
        });
    }

    let src_sr = edl.sample_rate.max(8000);
    let target_sr = cfg.target_sample_rate.max(8000);

    // Stage 1: Multi-threaded Rayon parallel EDL render (clips + gains + fades + micro-crossfades)
    const BLOCK_FRAMES: usize = 32768;
    let mut rendered = vec![0.0_f32; total_frames * 2];
    let num_blocks = (total_frames + BLOCK_FRAMES - 1) / BLOCK_FRAMES;
    let completed_blocks = AtomicU32::new(0);

    let cancel_check = || cancel_flag.load(Ordering::Relaxed);

    rendered
        .par_chunks_mut(BLOCK_FRAMES * 2)
        .enumerate()
        .try_for_each(|(block_idx, chunk)| {
            if cancel_check() {
                return Err(EngineError::Export {
                    msg: "Export cancelled".to_string(),
                });
            }
            let base_frame = (block_idx * BLOCK_FRAMES) as u64;
            let frames_in_chunk = chunk.len() / 2;
            for f in 0..frames_in_chunk {
                let t = base_frame + f as u64;
                let (l, r) = sample_edl_frame(edl, sources, t);
                chunk[f * 2] = l;
                chunk[f * 2 + 1] = r;
            }
            let done = completed_blocks.fetch_add(1, Ordering::Relaxed) + 1;
            let pct_bp = ((done as u64 * 4500) / num_blocks.max(1) as u64) as u32;
            progress_bp.store(pct_bp.min(4500), Ordering::Relaxed);
            Ok(())
        })?;

    if cancel_check() {
        return Err(EngineError::Export {
            msg: "Export cancelled".to_string(),
        });
    }

    // Stage 2: 32-bit float DSP FX Rack pass
    if cfg.apply_fx_rack {
        let mut fx = FxRackProcessor::new(src_sr);
        let dsp_chunk = 4096 * 2;
        let total_len = rendered.len();
        let mut pos = 0usize;
        while pos < total_len {
            if cancel_check() {
                return Err(EngineError::Export {
                    msg: "Export cancelled".to_string(),
                });
            }
            let end = (pos + dsp_chunk).min(total_len);
            fx.process_inplace(&mut rendered[pos..end], fx_params, None);
            pos = end;
            let pct_bp = 4500 + ((pos as u64 * 2000) / total_len.max(1) as u64) as u32;
            progress_bp.store(pct_bp.min(6500), Ordering::Relaxed);
        }
    } else {
        progress_bp.store(6500, Ordering::Relaxed);
    }

    // Stage 3: High-quality Rubato sinc sample rate conversion if target_sr != src_sr
    let mut final_pcm = if target_sr != src_sr {
        resample_stereo_sinc(&rendered, src_sr, target_sr, cancel_flag)?
    } else {
        rendered
    };
    progress_bp.store(7800, Ordering::Relaxed);

    if cancel_check() {
        return Err(EngineError::Export {
            msg: "Export cancelled".to_string(),
        });
    }

    // Stage 4: ITU-R BS.1770 / EBU R128 integrated LUFS measurement & normalization
    let (measured_lufs, measured_true_peak_db) =
        if let Some(target_lufs) = cfg.lufs_target.target_lufs() {
            normalize_buffer_to_lufs(
                &mut final_pcm,
                target_sr,
                target_lufs,
                cfg.true_peak_ceiling_db.clamp(-6.0, -0.1),
            )
        } else {
            measure_integrated_lufs_and_true_peak(&final_pcm, target_sr)
        };
    progress_bp.store(8800, Ordering::Relaxed);

    if cancel_check() {
        return Err(EngineError::Export {
            msg: "Export cancelled".to_string(),
        });
    }

    // Stage 5: Container encoding (WAV 16/24/32f, FLAC 16/24, or AAC-staging raw stereo f32)
    let out_path = Path::new(&cfg.output_path);
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| EngineError::Io {
            msg: format!("Failed creating export output directory: {}", e),
        })?;
    }

    match cfg.format {
        ExportFormat::Wav16 => write_wav_int(&final_pcm, target_sr, 16, out_path)?,
        ExportFormat::Wav24 => write_wav_int(&final_pcm, target_sr, 24, out_path)?,
        ExportFormat::Wav32Float => write_wav_f32(&final_pcm, target_sr, out_path)?,
        ExportFormat::Flac16 => write_flac(&final_pcm, target_sr, 16, out_path)?,
        ExportFormat::Flac24 => write_flac(&final_pcm, target_sr, 24, out_path)?,
        ExportFormat::AacM4aRawF32 => write_raw_stereo_f32(&final_pcm, out_path)?,
    }

    progress_bp.store(10_000, Ordering::Release);

    let rendered_frames = (final_pcm.len() / 2) as u64;
    let render_time_ms = (t0.elapsed().as_millis() as u64).max(1);
    let audio_dur_ms = (rendered_frames * 1000) / target_sr as u64;
    let realtime_speedup = audio_dur_ms as f32 / render_time_ms as f32;

    Ok(ExportResult {
        output_path: cfg.output_path.clone(),
        rendered_frames,
        sample_rate: target_sr,
        render_time_ms,
        realtime_speedup,
        measured_lufs,
        measured_true_peak_db,
    })
}

fn resample_stereo_sinc(
    interleaved: &[f32],
    from_sr: u32,
    to_sr: u32,
    cancel_flag: &AtomicBool,
) -> Result<Vec<f32>, EngineError> {
    let total_frames = interleaved.len() / 2;
    if total_frames == 0 || from_sr == to_sr {
        return Ok(interleaved.to_vec());
    }
    let ratio = to_sr as f64 / from_sr as f64;
    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.94,
        interpolation: SincInterpolationType::Cubic,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let chunk = 2048;
    let mut resampler = SincFixedIn::<f32>::new(ratio, 2.0, params, chunk, 2).map_err(|e| {
        EngineError::Export {
            msg: format!("Resampler init failed: {}", e),
        }
    })?;

    let expected_out_frames = ((total_frames as f64) * ratio).round() as usize;
    let mut out = Vec::with_capacity(expected_out_frames * 2 + 2048);
    let mut in_l = vec![0.0_f32; chunk];
    let mut in_r = vec![0.0_f32; chunk];
    let mut pos = 0usize;

    while pos < total_frames {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(EngineError::Export {
                msg: "Export cancelled".to_string(),
            });
        }
        let avail = (total_frames - pos).min(chunk);
        for i in 0..avail {
            let idx = (pos + i) * 2;
            in_l[i] = interleaved[idx];
            in_r[i] = interleaved[idx + 1];
        }
        if avail < chunk {
            in_l[avail..].fill(0.0);
            in_r[avail..].fill(0.0);
        }
        let res = resampler.process(&[&in_l[..], &in_r[..]], None).map_err(|e| {
            EngineError::Export {
                msg: format!("Resampler error: {}", e),
            }
        })?;
        for i in 0..res[0].len() {
            out.push(res[0][i]);
            out.push(res[1][i]);
        }
        pos += chunk;
    }

    let delay_frames = resampler.output_delay();
    let skip = (delay_frames * 2).min(out.len());
    if skip > 0 {
        out.drain(..skip);
    }
    out.truncate(expected_out_frames * 2);
    Ok(out)
}

fn write_wav_int(
    interleaved: &[f32],
    sample_rate: u32,
    bits_per_sample: u16,
    path: &Path,
) -> Result<(), EngineError> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| EngineError::Export {
        msg: format!("WAV create failed: {}", e),
    })?;
    let max_val = ((1_i64 << (bits_per_sample - 1)) - 1) as f64;
    for &s in interleaved {
        let clamped = s.clamp(-1.0, 1.0) as f64;
        let q = (clamped * max_val).round() as i32;
        writer.write_sample(q).map_err(|e| EngineError::Export {
            msg: format!("WAV write failed: {}", e),
        })?;
    }
    writer.finalize().map_err(|e| EngineError::Export {
        msg: format!("WAV finalize failed: {}", e),
    })
}

fn write_wav_f32(interleaved: &[f32], sample_rate: u32, path: &Path) -> Result<(), EngineError> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| EngineError::Export {
        msg: format!("WAV f32 create failed: {}", e),
    })?;
    for &s in interleaved {
        writer
            .write_sample(s.clamp(-1.0, 1.0))
            .map_err(|e| EngineError::Export {
                msg: format!("WAV f32 write failed: {}", e),
            })?;
    }
    writer.finalize().map_err(|e| EngineError::Export {
        msg: format!("WAV f32 finalize failed: {}", e),
    })
}

fn write_flac(
    interleaved: &[f32],
    sample_rate: u32,
    bits_per_sample: usize,
    path: &Path,
) -> Result<(), EngineError> {
    let max_val = ((1_i64 << (bits_per_sample - 1)) - 1) as f64;
    let samples_i32: Vec<i32> = interleaved
        .par_iter()
        .map(|&s| ((s.clamp(-1.0, 1.0) as f64) * max_val).round() as i32)
        .collect();

    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|e| EngineError::Export {
            msg: format!("FLAC config verify error: {:?}", e),
        })?;

    let source = flacenc::source::MemSource::from_samples(
        &samples_i32,
        2,
        bits_per_sample,
        sample_rate as usize,
    );
    let flac_stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| EngineError::Export {
            msg: format!("FLAC encoding error: {:?}", e),
        })?;

    let mut sink = ByteSink::new();
    flac_stream.write(&mut sink).map_err(|e| EngineError::Export {
        msg: format!("FLAC bitstream write error: {:?}", e),
    })?;
    let mut bytes = sink.into_inner();
    // Ensure STREAMINFO declares fixed block size (min_block_size == max_block_size) per RFC 9639
    // so strict decoders (e.g. Symphonia) accept fixed-blocksize frame numbering on partial trailing frames.
    if bytes.len() >= 42 && &bytes[0..4] == b"fLaC" {
        bytes[8] = bytes[10];
        bytes[9] = bytes[11];
    }
    std::fs::write(path, &bytes).map_err(|e| EngineError::Io {
        msg: format!("Failed writing FLAC output {}: {}", path.display(), e),
    })?;
    Ok(())
}

fn write_raw_stereo_f32(interleaved: &[f32], path: &Path) -> Result<(), EngineError> {
    let file = File::create(path).map_err(|e| EngineError::Io {
        msg: format!("Failed creating staging file: {}", e),
    })?;
    let mut w = BufWriter::with_capacity(256 * 1024, file);
    for &s in interleaved {
        w.write_all(&s.to_le_bytes()).map_err(|e| EngineError::Io {
            msg: format!("Failed writing staging PCM: {}", e),
        })?;
    }
    w.flush().map_err(|e| EngineError::Io {
        msg: format!("Failed flushing staging PCM: {}", e),
    })?;
    Ok(())
}
