use crate::autocut::features::{AnalysisFrame, SourceFeatureCache};
use crate::cache::MmapSource;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AutoCutMode {
    AdaptiveDsp,
    AiSpeechVad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AutoCutPreset {
    TightPodcast,
    NaturalVoiceover,
    FastReels,
    MusicSampleTrim,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct AutoCutConfig {
    pub mode: AutoCutMode,
    pub auto_adaptive_threshold: bool,
    pub threshold_db: f32,
    pub min_silence_ms: u32,
    pub pre_roll_ms: u32,
    pub post_roll_ms: u32,
    pub pause_compression: bool,
    pub target_pause_ms: u32,
    pub micro_crossfade_ms: u32,
    pub zero_crossing_snap: bool,
}

impl Default for AutoCutConfig {
    fn default() -> Self {
        Self::from_preset(AutoCutPreset::NaturalVoiceover)
    }
}

impl AutoCutConfig {
    pub fn from_preset(preset: AutoCutPreset) -> Self {
        match preset {
            AutoCutPreset::TightPodcast => Self {
                mode: AutoCutMode::AiSpeechVad,
                auto_adaptive_threshold: true,
                threshold_db: -34.0,
                min_silence_ms: 280,
                pre_roll_ms: 40,
                post_roll_ms: 65,
                pause_compression: true,
                target_pause_ms: 180,
                micro_crossfade_ms: 8,
                zero_crossing_snap: true,
            },
            AutoCutPreset::NaturalVoiceover => Self {
                mode: AutoCutMode::AiSpeechVad,
                auto_adaptive_threshold: true,
                threshold_db: -38.0,
                min_silence_ms: 450,
                pre_roll_ms: 45,
                post_roll_ms: 80,
                pause_compression: true,
                target_pause_ms: 250,
                micro_crossfade_ms: 10,
                zero_crossing_snap: true,
            },
            AutoCutPreset::FastReels => Self {
                mode: AutoCutMode::AiSpeechVad,
                auto_adaptive_threshold: true,
                threshold_db: -32.0,
                min_silence_ms: 160,
                pre_roll_ms: 30,
                post_roll_ms: 50,
                pause_compression: false,
                target_pause_ms: 0,
                micro_crossfade_ms: 6,
                zero_crossing_snap: true,
            },
            AutoCutPreset::MusicSampleTrim => Self {
                mode: AutoCutMode::AdaptiveDsp,
                auto_adaptive_threshold: false,
                threshold_db: -46.0,
                min_silence_ms: 350,
                pre_roll_ms: 15,
                post_roll_ms: 120,
                pause_compression: false,
                target_pause_ms: 0,
                micro_crossfade_ms: 12,
                zero_crossing_snap: true,
            },
            AutoCutPreset::Custom => Self {
                mode: AutoCutMode::AdaptiveDsp,
                auto_adaptive_threshold: true,
                threshold_db: -38.0,
                min_silence_ms: 400,
                pre_roll_ms: 45,
                post_roll_ms: 80,
                pause_compression: false,
                target_pause_ms: 250,
                micro_crossfade_ms: 8,
                zero_crossing_snap: true,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CutRegion {
    pub id: u64,
    pub start_sample: u64,
    pub end_sample: u64,
    pub excluded_keep: bool,
    pub manual_override: bool,
    pub avg_rms_db: f32,
    pub avg_vad_prob: f32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AutoCutReport {
    pub regions: Vec<CutRegion>,
    pub original_duration_ms: u64,
    pub new_duration_ms: u64,
    pub time_saved_ms: u64,
    pub time_saved_percent: f32,
    pub active_cuts_count: u32,
    pub resegmentation_latency_us: u64,
    pub vad_model_active: bool,
    pub vad_status_message: String,
}

/// Runs ultra-fast (<2ms) 1D segmentation over cached 10ms `AnalysisFrame`s without re-decoding audio.
pub fn resegment(
    cache: &SourceFeatureCache,
    source: Option<&MmapSource>,
    cfg: &AutoCutConfig,
    existing_overrides: &[CutRegion],
) -> AutoCutReport {
    let t0 = Instant::now();
    let frames = &cache.frames;
    let sr = cache.sample_rate.max(8000) as u64;
    let total_samples = cache.total_source_frames;
    let hop = cache.hop_samples.max(1);

    if frames.is_empty() || total_samples == 0 {
        return AutoCutReport {
            regions: Vec::new(),
            original_duration_ms: 0,
            new_duration_ms: 0,
            time_saved_ms: 0,
            time_saved_percent: 0.0,
            active_cuts_count: 0,
            resegmentation_latency_us: t0.elapsed().as_micros() as u64,
            vad_model_active: cache.vad_active,
            vad_status_message: cache.vad_status_message.clone(),
        };
    }

    let use_vad = cfg.mode == AutoCutMode::AiSpeechVad && cache.vad_active;
    let n = frames.len();

    // Sliding 10th-percentile noise floor over ±4 seconds (±400 frames) in O(N)
    let noise_floors = if cfg.auto_adaptive_threshold {
        compute_sliding_10th_percentile_db(frames, 400)
    } else {
        Vec::new()
    };

    let manual_thresh = cfg.threshold_db.clamp(-60.0, -10.0);
    // In auto-adaptive mode, threshold_db biases sensitivity relative to -38 dB nominal
    let adaptive_bias = (manual_thresh + 38.0).clamp(-14.0, 14.0);
    let vad_prob_cutoff = if cfg.auto_adaptive_threshold {
        (0.35 + adaptive_bias * 0.015).clamp(0.15, 0.70)
    } else {
        (0.35 + (manual_thresh + 36.0) * 0.012).clamp(0.12, 0.75)
    };

    let mut is_active = vec![false; n];
    for i in 0..n {
        let f = &frames[i];
        let eff_thresh = if cfg.auto_adaptive_threshold {
            (noise_floors[i] + 7.5 + adaptive_bias * 0.5).clamp(-58.0, -12.0)
        } else {
            manual_thresh
        };

        let active_dsp = f.rms_db > eff_thresh
            && !(f.rms_db < eff_thresh + 4.5 && f.spectral_flatness > 0.74 && f.zcr > 0.32);

        is_active[i] = if use_vad {
            let vad_speech = f.vad_speech_prob >= vad_prob_cutoff;
            // Fusion: keep speech OR clear loud non-noise acoustic transients
            let loud_tonal_transient =
                f.rms_db > (eff_thresh + 10.0) && f.spectral_flatness < 0.72;
            vad_speech || loud_tonal_transient
        } else {
            active_dsp
        };
    }

    // 1-frame morphological closing to bridge micro-syllable dips (20ms)
    if n >= 3 {
        let snapshot = is_active.clone();
        for i in 1..(n - 1) {
            if !snapshot[i] && snapshot[i - 1] && snapshot[i + 1] {
                is_active[i] = true;
            }
        }
    }

    let min_silence_frames = ((cfg.min_silence_ms.clamp(100, 5000) + 5) / 10).max(1) as usize;
    let pre_roll_samples = (cfg.pre_roll_ms.min(300) as u64 * sr) / 1000;
    let post_roll_samples = (cfg.post_roll_ms.min(300) as u64 * sr) / 1000;
    let target_pause_samples = (cfg.target_pause_ms.min(2000) as u64 * sr) / 1000;
    let min_cut_samples = (30 * sr) / 1000; // minimum 30ms cut to allow clean micro-crossfade
    let snap_radius = if cfg.zero_crossing_snap {
        (2 * sr) / 1000 // ±2ms zero-crossing search radius
    } else {
        0
    };

    let mut regions = Vec::new();
    let mut next_id = 1u64;
    let mut i = 0usize;

    while i < n {
        if is_active[i] {
            i += 1;
            continue;
        }
        let start_f = i;
        while i < n && !is_active[i] {
            i += 1;
        }
        let end_f = i;
        let run_len = end_f - start_f;
        if run_len < min_silence_frames {
            continue;
        }

        let raw_start_sample = (start_f * hop) as u64;
        let raw_end_sample = ((end_f * hop) as u64).min(total_samples);

        // Preserve post-roll after speech end (unless silence starts right at sample 0)
        let mut cut_start = if start_f == 0 {
            0
        } else {
            raw_start_sample.saturating_add(post_roll_samples)
        };
        // Preserve pre-roll before next speech onset (unless silence runs to EOF)
        let mut cut_end = if end_f >= n {
            total_samples
        } else {
            raw_end_sample.saturating_sub(pre_roll_samples)
        };

        if cut_end <= cut_start + min_cut_samples {
            continue;
        }

        // Pause Compression: leave `target_pause_ms` gap instead of removing 100% of silence
        if cfg.pause_compression && target_pause_samples > 0 && start_f > 0 && end_f < n {
            let avail = cut_end - cut_start;
            if avail <= target_pause_samples + min_cut_samples {
                continue;
            }
            // Keep first half before and second half after (natural centered pause)
            let half_keep = target_pause_samples / 2;
            cut_start += half_keep;
            cut_end -= target_pause_samples - half_keep;
        }

        if cut_end <= cut_start + min_cut_samples {
            continue;
        }

        // Mandatory ±2ms Zero-Crossing Snap
        if snap_radius > 0 {
            if let Some(src) = source {
                if cut_start > 0 {
                    cut_start = snap_to_zero_crossing(src, cut_start, snap_radius);
                }
                if cut_end < total_samples {
                    cut_end = snap_to_zero_crossing(src, cut_end, snap_radius);
                }
            }
        }

        if cut_end <= cut_start + min_cut_samples {
            continue;
        }

        let (avg_rms, avg_vad) = region_stats(&frames[start_f..end_f]);

        // Preserve user Keep/Cut exclusion toggle if an existing override overlaps >50%
        let excluded_keep = existing_overrides.iter().any(|ov| {
            ov.excluded_keep && overlap_ratio(cut_start, cut_end, ov.start_sample, ov.end_sample) > 0.4
        });

        regions.push(CutRegion {
            id: next_id,
            start_sample: cut_start,
            end_sample: cut_end,
            excluded_keep,
            manual_override: false,
            avg_rms_db: avg_rms,
            avg_vad_prob: avg_vad,
        });
        next_id += 1;
    }

    // Re-insert any manually dragged/created overrides that didn't get matched above
    for ov in existing_overrides {
        if ov.manual_override {
            let overlaps = regions.iter().any(|r| {
                overlap_ratio(r.start_sample, r.end_sample, ov.start_sample, ov.end_sample) > 0.25
            });
            if !overlaps {
                let mut cloned = *ov;
                cloned.id = next_id;
                next_id += 1;
                regions.push(cloned);
            }
        }
    }
    regions.sort_by_key(|r| r.start_sample);

    let report = build_report(
        regions,
        total_samples,
        sr as u32,
        t0.elapsed().as_micros() as u64,
        cache.vad_active,
        cache.vad_status_message.clone(),
    );
    report
}

pub fn build_report(
    regions: Vec<CutRegion>,
    total_samples: u64,
    sample_rate: u32,
    latency_us: u64,
    vad_model_active: bool,
    vad_status_message: String,
) -> AutoCutReport {
    let sr = sample_rate.max(8000) as u64;
    let original_duration_ms = (total_samples * 1000) / sr;
    let mut active_cut_samples = 0u64;
    let mut active_cuts_count = 0u32;
    for r in &regions {
        if !r.excluded_keep && r.end_sample > r.start_sample {
            active_cut_samples += r.end_sample - r.start_sample;
            active_cuts_count += 1;
        }
    }
    let time_saved_ms = ((active_cut_samples * 1000) / sr).min(original_duration_ms);
    let new_duration_ms = original_duration_ms.saturating_sub(time_saved_ms);
    let time_saved_percent = if original_duration_ms > 0 {
        (time_saved_ms as f32 / original_duration_ms as f32) * 100.0
    } else {
        0.0
    };

    AutoCutReport {
        regions,
        original_duration_ms,
        new_duration_ms,
        time_saved_ms,
        time_saved_percent,
        active_cuts_count,
        resegmentation_latency_us: latency_us,
        vad_model_active,
        vad_status_message,
    }
}

/// Snaps `target_sample` to the nearest zero crossing within `[target - radius, target + radius]`.
pub fn snap_to_zero_crossing(source: &MmapSource, target_sample: u64, radius: u64) -> u64 {
    let total = source.total_frames;
    if total < 2 {
        return target_sample.min(total);
    }
    let lo = target_sample.saturating_sub(radius).max(1);
    let hi = (target_sample + radius).min(total - 1);
    if lo > hi {
        return target_sample.min(total);
    }

    let samples = source.samples_f32();
    let mut best_idx = target_sample.clamp(lo, hi);
    let mut best_score = f32::INFINITY;

    for f in lo..=hi {
        let i0 = ((f - 1) as usize) * 2;
        let i1 = (f as usize) * 2;
        if i1 + 1 >= samples.len() {
            break;
        }
        let s0 = 0.5 * (samples[i0] + samples[i0 + 1]);
        let s1 = 0.5 * (samples[i1] + samples[i1 + 1]);

        let is_crossing = (s0 <= 0.0 && s1 >= 0.0) || (s0 >= 0.0 && s1 <= 0.0);
        let dist_penalty = (f as i64 - target_sample as i64).unsigned_abs() as f32 * 1e-5;
        let score = if is_crossing {
            s1.abs() + dist_penalty
        } else {
            10.0 + s1.abs() + dist_penalty
        };

        if score < best_score {
            best_score = score;
            best_idx = f;
        }
    }
    best_idx
}

/// Computes local 10th-percentile `rms_db` in O(N) using a 101-bin 1dB sliding histogram.
fn compute_sliding_10th_percentile_db(frames: &[AnalysisFrame], half_win: usize) -> Vec<f32> {
    let n = frames.len();
    let mut out = vec![-55.0_f32; n];
    if n == 0 {
        return out;
    }

    let mut hist = [0u32; 101]; // bins -100..=0 dB
    let mut win_total = 0u32;

    let bin_of = |db: f32| -> usize { (db.round() as isize + 100).clamp(0, 100) as usize };

    // Initialize [0 .. min(n, half_win + 1))
    let init_end = (half_win + 1).min(n);
    for f in &frames[..init_end] {
        hist[bin_of(f.rms_db)] += 1;
        win_total += 1;
    }

    for i in 0..n {
        if i > 0 {
            let add_idx = i + half_win;
            if add_idx < n {
                hist[bin_of(frames[add_idx].rms_db)] += 1;
                win_total += 1;
            }
            if i > half_win {
                let rem_idx = i - half_win - 1;
                let b = bin_of(frames[rem_idx].rms_db);
                if hist[b] > 0 {
                    hist[b] -= 1;
                    win_total -= 1;
                }
            }
        }

        let target_rank = ((win_total as f32) * 0.10).ceil() as u32;
        let target_rank = target_rank.max(1);
        let mut cum = 0u32;
        let mut p10 = -60.0_f32;
        for (b, &cnt) in hist.iter().enumerate() {
            cum += cnt;
            if cum >= target_rank {
                p10 = (b as f32) - 100.0;
                break;
            }
        }
        out[i] = p10;
    }

    out
}

fn region_stats(slice: &[AnalysisFrame]) -> (f32, f32) {
    if slice.is_empty() {
        return (-96.0, -1.0);
    }
    let mut rms_sum = 0.0_f64;
    let mut vad_sum = 0.0_f64;
    let mut vad_cnt = 0usize;
    for f in slice {
        rms_sum += f.rms_db as f64;
        if f.vad_speech_prob >= 0.0 {
            vad_sum += f.vad_speech_prob as f64;
            vad_cnt += 1;
        }
    }
    let avg_rms = (rms_sum / slice.len() as f64) as f32;
    let avg_vad = if vad_cnt > 0 {
        (vad_sum / vad_cnt as f64) as f32
    } else {
        -1.0
    };
    (avg_rms, avg_vad)
}

fn overlap_ratio(a0: u64, a1: u64, b0: u64, b1: u64) -> f32 {
    let lo = a0.max(b0);
    let hi = a1.min(b1);
    if hi <= lo {
        return 0.0;
    }
    let inter = (hi - lo) as f32;
    let min_len = (a1 - a0).min(b1 - b0).max(1) as f32;
    inter / min_len
}
