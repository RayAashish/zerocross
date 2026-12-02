use crate::autocut::vad::SileroVadRunner;
use crate::cache::MmapSource;
use crate::EngineError;
use rayon::prelude::*;
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;
use std::f32::consts::PI;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

const FEATURES_MAGIC: &[u8; 8] = b"SNFT0001";

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AnalysisFrame {
    pub rms_db: f32,
    pub zcr: f32,
    pub spectral_flatness: f32,
    /// `[0.0, 1.0]` when Silero VAD ran cleanly; `-1.0` when unavailable/fallback.
    pub vad_speech_prob: f32,
}

#[derive(Debug, Clone)]
pub struct SourceFeatureCache {
    pub source_id: u64,
    pub sample_rate: u32,
    pub total_source_frames: u64,
    pub hop_samples: usize,
    pub window_samples: usize,
    pub frames: Vec<AnalysisFrame>,
    pub vad_active: bool,
    pub vad_status_message: String,
}

impl SourceFeatureCache {
    /// Extracts (or loads from disk cache) 10ms hop feature frames across the source file.
    /// Runs DSP feature extraction and Silero VAD inference in parallel via Rayon.
    pub fn build_or_load(
        source: &MmapSource,
        cache_dir: &Path,
        vad_runner: Option<&SileroVadRunner>,
        vad_status: &str,
    ) -> Result<Arc<Self>, EngineError> {
        let cache_file = cache_dir.join(format!("source_{}.features.bin", source.id));
        if cache_file.exists() {
            if let Ok(loaded) = Self::load_from_file(&cache_file, source) {
                // If VAD runner is now available but cached file didn't have VAD, recompute cleanly
                if loaded.vad_active || vad_runner.is_none() {
                    return Ok(Arc::new(loaded));
                }
            }
        }

        let computed = Self::compute_from_source(source, vad_runner, vad_status)?;
        if let Err(e) = computed.save_to_file(&cache_file) {
            log::warn!("Failed persisting feature cache {}: {}", cache_file.display(), e);
        }
        Ok(Arc::new(computed))
    }

    pub fn compute_from_source(
        source: &MmapSource,
        vad_runner: Option<&SileroVadRunner>,
        vad_status: &str,
    ) -> Result<Self, EngineError> {
        let sr = source.sample_rate.max(8000);
        let hop_samples = (sr as usize / 100).max(1); // 10 ms hop
        let window_samples = (sr as usize / 50).max(2); // 20 ms Hann window
        let total_frames = source.total_frames as usize;
        let num_10ms = ((total_frames + hop_samples - 1) / hop_samples).max(1);
        let interleaved = source.samples_f32();

        let fft_size = window_samples.next_power_of_two().max(256);
        let hann: Vec<f32> = (0..window_samples)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / window_samples as f32).cos()))
            .collect();

        let (mut dsp_frames, vad_result) = rayon::join(
            || {
                let mut planner = FftPlanner::<f32>::new();
                let fft = planner.plan_fft_forward(fft_size);
                let scratch_len = fft.get_inplace_scratch_len();

                (0..num_10ms)
                    .into_par_iter()
                    .map_init(
                        || {
                            (
                                vec![Complex::default(); fft_size],
                                vec![Complex::default(); scratch_len],
                            )
                        },
                        |(fft_buf, scratch), frame_idx| {
                            let center = frame_idx * hop_samples;
                            let start = center.saturating_sub(window_samples / 2);

                            let mut sq_sum = 0.0_f64;
                            let mut zc = 0usize;
                            let mut prev_s = 0.0_f32;
                            let mut win_norm = 0.0_f64;

                            fft_buf.fill(Complex::default());

                            for i in 0..window_samples {
                                let src_f = start + i;
                                let s = if src_f < total_frames && (src_f * 2 + 1) < interleaved.len() {
                                    0.5 * (interleaved[src_f * 2] + interleaved[src_f * 2 + 1])
                                } else {
                                    0.0
                                };
                                let w = hann[i];
                                let sw = s * w;
                                sq_sum += (sw as f64) * (sw as f64);
                                win_norm += (w as f64) * (w as f64);
                                fft_buf[i] = Complex::new(sw, 0.0);

                                if i > 0 && ((prev_s >= 0.0 && s < 0.0) || (prev_s < 0.0 && s >= 0.0)) {
                                    zc += 1;
                                }
                                prev_s = s;
                            }

                            let rms = (sq_sum / win_norm.max(1e-6)).sqrt() as f32;
                            let rms_db = (20.0 * rms.max(1e-5).log10()).clamp(-100.0, 0.0);
                            let zcr = zc as f32 / (window_samples - 1).max(1) as f32;

                            fft.process_with_scratch(fft_buf, scratch);

                            // Spectral flatness (Wiener entropy) over positive frequency bins 1..N/2
                            let bins = fft_size / 2;
                            let mut log_sum = 0.0_f64;
                            let mut arith_sum = 0.0_f64;
                            for k in 1..bins {
                                let p = (fft_buf[k].norm_sqr() as f64).max(1e-18);
                                log_sum += p.ln();
                                arith_sum += p;
                            }
                            let cnt = (bins - 1).max(1) as f64;
                            let geom_mean = (log_sum / cnt).exp();
                            let arith_mean = (arith_sum / cnt).max(1e-18);
                            let spectral_flatness = (geom_mean / arith_mean).clamp(0.0, 1.0) as f32;

                            AnalysisFrame {
                                rms_db,
                                zcr,
                                spectral_flatness,
                                vad_speech_prob: -1.0,
                            }
                        },
                    )
                    .collect::<Vec<_>>()
            },
            || -> (Option<Vec<f32>>, String) {
                if let Some(vad) = vad_runner {
                    match vad.infer_10ms_probabilities(interleaved, sr, num_10ms) {
                        Ok(probs) => (Some(probs), vad_status.to_string()),
                        Err(e) => {
                            let msg = format!("Silero VAD runtime fallback to Adaptive DSP: {}", e);
                            log::error!("{}", msg);
                            (None, msg)
                        }
                    }
                } else {
                    (None, vad_status.to_string())
                }
            },
        );

        let (vad_probs_opt, final_vad_msg) = vad_result;
        let vad_active = if let Some(probs) = vad_probs_opt {
            for (f, p) in dsp_frames.iter_mut().zip(probs.into_iter()) {
                f.vad_speech_prob = p;
            }
            true
        } else {
            false
        };

        Ok(Self {
            source_id: source.id,
            sample_rate: sr,
            total_source_frames: source.total_frames,
            hop_samples,
            window_samples,
            frames: dsp_frames,
            vad_active,
            vad_status_message: final_vad_msg,
        })
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), EngineError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
            .map_err(|e| EngineError::Io { msg: e.to_string() })?;
        let mut w = BufWriter::with_capacity(128 * 1024, file);
        w.write_all(FEATURES_MAGIC).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&self.sample_rate.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&self.total_source_frames.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&(self.hop_samples as u32).to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&(self.window_samples as u32).to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&[if self.vad_active { 1u8 } else { 0u8 }]).map_err(|e| EngineError::Io { msg: e.to_string() })?;

        let msg_bytes = self.vad_status_message.as_bytes();
        w.write_all(&(msg_bytes.len() as u32).to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(msg_bytes).map_err(|e| EngineError::Io { msg: e.to_string() })?;

        w.write_all(&(self.frames.len() as u64).to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        for f in &self.frames {
            w.write_all(&f.rms_db.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            w.write_all(&f.zcr.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            w.write_all(&f.spectral_flatness.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            w.write_all(&f.vad_speech_prob.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        }
        w.flush().map_err(|e| EngineError::Io { msg: e.to_string() })?;
        Ok(())
    }

    pub fn load_from_file(path: &Path, source: &MmapSource) -> Result<Self, EngineError> {
        let file = File::open(path).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        let mut r = BufReader::with_capacity(128 * 1024, file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        if &magic != FEATURES_MAGIC {
            return Err(EngineError::Decode { msg: "Invalid feature cache magic".into() });
        }
        let sr = read_u32(&mut r)?;
        let total_source_frames = read_u64(&mut r)?;
        if sr != source.sample_rate || total_source_frames != source.total_frames {
            return Err(EngineError::Decode { msg: "Feature cache metadata mismatch".into() });
        }
        let hop_samples = read_u32(&mut r)? as usize;
        let window_samples = read_u32(&mut r)? as usize;
        let mut vad_byte = [0u8; 1];
        r.read_exact(&mut vad_byte).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        let vad_active = vad_byte[0] != 0;

        let msg_len = read_u32(&mut r)? as usize;
        let mut msg_buf = vec![0u8; msg_len.min(4096)];
        r.read_exact(&mut msg_buf).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        let vad_status_message = String::from_utf8_lossy(&msg_buf).to_string();

        let count = read_u64(&mut r)? as usize;
        let mut frames = Vec::with_capacity(count);
        let mut raw = [0u8; 16];
        for _ in 0..count {
            r.read_exact(&mut raw).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            frames.push(AnalysisFrame {
                rms_db: f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                zcr: f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                spectral_flatness: f32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                vad_speech_prob: f32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
            });
        }

        Ok(Self {
            source_id: source.id,
            sample_rate: sr,
            total_source_frames,
            hop_samples,
            window_samples,
            frames,
            vad_active,
            vad_status_message,
        })
    }
}

fn read_u32(r: &mut impl Read) -> Result<u32, EngineError> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| EngineError::Io { msg: e.to_string() })?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> Result<u64, EngineError> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| EngineError::Io { msg: e.to_string() })?;
    Ok(u64::from_le_bytes(b))
}
