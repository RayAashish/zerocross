#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct GateConfig {
    pub enabled: bool,
    pub threshold_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -48.0,
            attack_ms: 4.0,
            release_ms: 80.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CompressorConfig {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl Default for CompressorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 3.5,
            attack_ms: 8.0,
            release_ms: 120.0,
            makeup_db: 2.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LimiterConfig {
    pub enabled: bool,
    pub ceiling_db: f32,
    pub lookahead_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ceiling_db: -1.0,
            lookahead_ms: 3.0,
        }
    }
}

pub struct NoiseGate {
    sample_rate: f32,
    env: f32,
    gain: f32,
}

impl NoiseGate {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000) as f32,
            env: 0.0,
            gain: 1.0,
        }
    }

    pub fn set_sample_rate(&mut self, sr: u32) {
        self.sample_rate = sr.max(8000) as f32;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.gain = 1.0;
    }

    #[inline]
    pub fn process_inplace(&mut self, interleaved: &mut [f32], cfg: &GateConfig) {
        if !cfg.enabled {
            return;
        }
        let thresh_lin = db_to_lin(cfg.threshold_db.clamp(-85.0, 0.0));
        let hyst_close = thresh_lin * 0.794; // ~2 dB hysteresis
        let atk_coef = exp_coeff(cfg.attack_ms.max(0.2), self.sample_rate);
        let rel_coef = exp_coeff(cfg.release_ms.max(5.0), self.sample_rate);

        for frame in interleaved.chunks_exact_mut(2) {
            let level = frame[0].abs().max(frame[1].abs());
            if level > self.env {
                self.env = atk_coef * self.env + (1.0 - atk_coef) * level;
            } else {
                self.env = rel_coef * self.env + (1.0 - rel_coef) * level;
            }

            let target = if self.env >= thresh_lin {
                1.0
            } else if self.env <= hyst_close {
                0.01 // -40 dB soft floor instead of hard mute to avoid chatter
            } else {
                self.gain
            };

            let g_coef = if target > self.gain { atk_coef } else { rel_coef };
            self.gain = g_coef * self.gain + (1.0 - g_coef) * target;

            frame[0] *= self.gain;
            frame[1] *= self.gain;
        }
    }
}

pub struct StereoCompressor {
    sample_rate: f32,
    env_db: f32,
    pub last_gr_db: f32,
}

impl StereoCompressor {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000) as f32,
            env_db: -96.0,
            last_gr_db: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sr: u32) {
        self.sample_rate = sr.max(8000) as f32;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.env_db = -96.0;
        self.last_gr_db = 0.0;
    }

    #[inline]
    pub fn process_inplace(&mut self, interleaved: &mut [f32], cfg: &CompressorConfig) -> f32 {
        if !cfg.enabled {
            self.last_gr_db = 0.0;
            return 0.0;
        }
        let thresh = cfg.threshold_db.clamp(-60.0, 0.0);
        let ratio = cfg.ratio.clamp(1.0, 20.0);
        let atk_coef = exp_coeff(cfg.attack_ms.max(0.2), self.sample_rate);
        let rel_coef = exp_coeff(cfg.release_ms.max(5.0), self.sample_rate);
        let makeup = db_to_lin(cfg.makeup_db.clamp(-12.0, 24.0));
        let slope = 1.0 - (1.0 / ratio);

        let mut peak_gr_db = 0.0_f32;
        for frame in interleaved.chunks_exact_mut(2) {
            let det = frame[0].abs().max(frame[1].abs()).max(1e-6);
            let det_db = 20.0 * det.log10();
            let over_db = (det_db - thresh).max(0.0);
            let target_gr_db = over_db * slope;

            if target_gr_db > self.env_db {
                self.env_db = atk_coef * self.env_db + (1.0 - atk_coef) * target_gr_db;
            } else {
                self.env_db = rel_coef * self.env_db + (1.0 - rel_coef) * target_gr_db;
            }
            if self.env_db < 0.0 {
                self.env_db = 0.0;
            }

            if self.env_db > peak_gr_db {
                peak_gr_db = self.env_db;
            }

            let gain = db_to_lin(-self.env_db) * makeup;
            frame[0] *= gain;
            frame[1] *= gain;
        }

        self.last_gr_db = peak_gr_db;
        peak_gr_db
    }
}

/// Pre-allocated circular lookahead brickwall True-Peak Limiter (zero RT allocations).
const MAX_LOOKAHEAD_FRAMES: usize = 512;

pub struct LookaheadLimiter {
    sample_rate: f32,
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    write_idx: usize,
    gain: f32,
    prev_l: [f32; 3],
    prev_r: [f32; 3],
}

impl LookaheadLimiter {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000) as f32,
            delay_l: vec![0.0; MAX_LOOKAHEAD_FRAMES],
            delay_r: vec![0.0; MAX_LOOKAHEAD_FRAMES],
            write_idx: 0,
            gain: 1.0,
            prev_l: [0.0; 3],
            prev_r: [0.0; 3],
        }
    }

    pub fn set_sample_rate(&mut self, sr: u32) {
        self.sample_rate = sr.max(8000) as f32;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.write_idx = 0;
        self.gain = 1.0;
        self.prev_l = [0.0; 3];
        self.prev_r = [0.0; 3];
    }

    #[inline]
    pub fn process_inplace(&mut self, interleaved: &mut [f32], cfg: &LimiterConfig) {
        if !cfg.enabled {
            return;
        }
        let ceiling = db_to_lin(cfg.ceiling_db.clamp(-12.0, -0.05));
        let look_frames = ((cfg.lookahead_ms.clamp(0.5, 5.0) * 0.001 * self.sample_rate) as usize)
            .clamp(1, MAX_LOOKAHEAD_FRAMES - 1);
        let rel_coef = exp_coeff(65.0, self.sample_rate);
        let atk_coef = 1.0 - (1.0 / (look_frames as f32 + 1.0));

        for frame in interleaved.chunks_exact_mut(2) {
            let in_l = sanitize(frame[0]);
            let in_r = sanitize(frame[1]);

            // Estimate 4x inter-sample peak via Catmull-Rom cubic interpolation on recent samples
            let tp_l = estimate_true_peak(&self.prev_l, in_l);
            let tp_r = estimate_true_peak(&self.prev_r, in_r);
            self.prev_l = [self.prev_l[1], self.prev_l[2], in_l];
            self.prev_r = [self.prev_r[1], self.prev_r[2], in_r];

            let peak = tp_l.max(tp_r).max(in_l.abs()).max(in_r.abs());

            let read_idx = (self.write_idx + MAX_LOOKAHEAD_FRAMES - look_frames) % MAX_LOOKAHEAD_FRAMES;
            let delayed_l = self.delay_l[read_idx];
            let delayed_r = self.delay_r[read_idx];

            self.delay_l[self.write_idx] = in_l;
            self.delay_r[self.write_idx] = in_r;
            self.write_idx = (self.write_idx + 1) % MAX_LOOKAHEAD_FRAMES;

            let desired_gain = if peak > ceiling {
                ceiling / peak
            } else {
                1.0
            };

            if desired_gain < self.gain {
                self.gain = atk_coef * self.gain + (1.0 - atk_coef) * desired_gain;
                // Hard safety guard so delayed output never exceeds ceiling
                let delayed_peak = delayed_l.abs().max(delayed_r.abs());
                if delayed_peak * self.gain > ceiling && delayed_peak > 1e-9 {
                    self.gain = ceiling / delayed_peak;
                }
            } else {
                self.gain = rel_coef * self.gain + (1.0 - rel_coef) * desired_gain;
            }

            frame[0] = (delayed_l * self.gain).clamp(-ceiling, ceiling);
            frame[1] = (delayed_r * self.gain).clamp(-ceiling, ceiling);
        }
    }
}

#[inline]
fn estimate_true_peak(p: &[f32; 3], x3: f32) -> f32 {
    // 4-point Catmull-Rom at t = 0.25, 0.5, 0.75 between p[1] and p[2]
    let x0 = p[0];
    let x1 = p[1];
    let x2 = p[2];
    let mut m = x1.abs().max(x2.abs());
    for &t in &[0.25_f32, 0.5_f32, 0.75_f32] {
        let t2 = t * t;
        let t3 = t2 * t;
        let y = 0.5
            * ((2.0 * x1)
                + (-x0 + x2) * t
                + (2.0 * x0 - 5.0 * x1 + 4.0 * x2 - x3) * t2
                + (-x0 + 3.0 * x1 - 3.0 * x2 + x3) * t3);
        let a = y.abs();
        if a > m {
            m = a;
        }
    }
    m
}

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-6).log10()
}

#[inline]
fn exp_coeff(time_ms: f32, sr: f32) -> f32 {
    (-1.0 / ((time_ms * 0.001) * sr).max(1.0)).exp()
}

#[inline]
fn sanitize(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-32.0, 32.0)
    } else {
        0.0
    }
}
