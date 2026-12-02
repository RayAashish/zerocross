use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EqBandKind {
    LowShelf,
    Peaking,
    HighShelf,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EqBandConfig {
    pub kind: EqBandKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for EqBandConfig {
    fn default() -> Self {
        Self {
            kind: EqBandKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        }
    }
}

pub fn default_eq_bands() -> [EqBandConfig; 5] {
    [
        EqBandConfig { kind: EqBandKind::LowShelf, freq_hz: 80.0, gain_db: 0.0, q: 0.707 },
        EqBandConfig { kind: EqBandKind::Peaking, freq_hz: 250.0, gain_db: 0.0, q: 1.0 },
        EqBandConfig { kind: EqBandKind::Peaking, freq_hz: 1000.0, gain_db: 0.0, q: 1.0 },
        EqBandConfig { kind: EqBandKind::Peaking, freq_hz: 4000.0, gain_db: 0.0, q: 1.0 },
        EqBandConfig { kind: EqBandKind::HighShelf, freq_hz: 10000.0, gain_db: 0.0, q: 0.707 },
    ]
}

#[derive(Debug, Clone, Copy)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

impl BiquadCoeffs {
    /// Robert Bristow-Johnson (RBJ) Audio EQ Cookbook biquad design.
    pub fn from_band(band: EqBandConfig, sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let freq = band.freq_hz.clamp(16.0, sr * 0.48);
        let gain_db = band.gain_db.clamp(-24.0, 24.0);
        let q = band.q.clamp(0.1, 16.0);

        if gain_db.abs() < 1e-4 && band.kind == EqBandKind::Peaking {
            return Self::default();
        }

        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            EqBandKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            EqBandKind::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            EqBandKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
        };

        let inv_a0 = if a0.abs() > 1e-12 { 1.0 / a0 } else { 1.0 };
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }

    /// Evaluates magnitude response |H(e^{jω})| at `freq_hz`.
    pub fn magnitude_at(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq_hz / sample_rate.max(8000.0);
        let cw = w.cos();
        let sw = w.sin();
        let c2w = (2.0 * w).cos();
        let s2w = (2.0 * w).sin();

        let num_re = self.b0 + self.b1 * cw + self.b2 * c2w;
        let num_im = -self.b1 * sw - self.b2 * s2w;
        let den_re = 1.0 + self.a1 * cw + self.a2 * c2w;
        let den_im = -self.a1 * sw - self.a2 * s2w;

        let num_sq = num_re * num_re + num_im * num_im;
        let den_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        (num_sq / den_sq).sqrt()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct StereoBiquadStage {
    pub coeffs: BiquadCoeffs,
    pub last_cfg: EqBandConfig,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl StereoBiquadStage {
    pub fn new(cfg: EqBandConfig, sample_rate: f32) -> Self {
        Self {
            coeffs: BiquadCoeffs::from_band(cfg, sample_rate),
            last_cfg: cfg,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    #[inline]
    pub fn update_if_changed(&mut self, cfg: EqBandConfig, sample_rate: f32) {
        if cfg.freq_hz.to_bits() != self.last_cfg.freq_hz.to_bits()
            || cfg.gain_db.to_bits() != self.last_cfg.gain_db.to_bits()
            || cfg.q.to_bits() != self.last_cfg.q.to_bits()
            || cfg.kind != self.last_cfg.kind
        {
            self.coeffs = BiquadCoeffs::from_band(cfg, sample_rate);
            self.last_cfg = cfg;
        }
    }

    #[inline]
    pub fn process_stereo_sample(&mut self, l: f32, r: f32) -> (f32, f32) {
        let c = self.coeffs;
        // Direct Form II Transposed for numerical stability in 32-bit float
        let yl = c.b0 * l + self.z1_l;
        self.z1_l = c.b1 * l - c.a1 * yl + self.z2_l;
        self.z2_l = c.b2 * l - c.a2 * yl;

        let yr = c.b0 * r + self.z1_r;
        self.z1_r = c.b1 * r - c.a1 * yr + self.z2_r;
        self.z2_r = c.b2 * r - c.a2 * yr;

        // Flush denormals
        if self.z1_l.abs() < 1e-24 { self.z1_l = 0.0; }
        if self.z2_l.abs() < 1e-24 { self.z2_l = 0.0; }
        if self.z1_r.abs() < 1e-24 { self.z1_r = 0.0; }
        if self.z2_r.abs() < 1e-24 { self.z2_r = 0.0; }

        (yl, yr)
    }
}

pub struct ParametricEq5 {
    sample_rate: f32,
    stages: [StereoBiquadStage; 5],
}

impl ParametricEq5 {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        let defs = default_eq_bands();
        Self {
            sample_rate: sr,
            stages: [
                StereoBiquadStage::new(defs[0], sr),
                StereoBiquadStage::new(defs[1], sr),
                StereoBiquadStage::new(defs[2], sr),
                StereoBiquadStage::new(defs[3], sr),
                StereoBiquadStage::new(defs[4], sr),
            ],
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate as f32;
        for s in &mut self.stages {
            s.coeffs = BiquadCoeffs::from_band(s.last_cfg, self.sample_rate);
            s.reset();
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }

    #[inline]
    pub fn process_inplace(&mut self, interleaved: &mut [f32], bands: &[EqBandConfig; 5]) {
        for i in 0..5 {
            self.stages[i].update_if_changed(bands[i], self.sample_rate);
        }
        for frame in interleaved.chunks_exact_mut(2) {
            let mut l = frame[0];
            let mut r = frame[1];
            for s in &mut self.stages {
                (l, r) = s.process_stereo_sample(l, r);
            }
            frame[0] = l;
            frame[1] = r;
        }
    }
}

/// Evaluates combined 5-band EQ magnitude response (in dB) at arbitrary frequencies.
pub fn evaluate_eq_curve_db(bands: &[EqBandConfig], sample_rate: u32, freqs_hz: &[f32]) -> Vec<f32> {
    let sr = sample_rate.max(8000) as f32;
    let coeffs: Vec<BiquadCoeffs> = bands
        .iter()
        .map(|&b| BiquadCoeffs::from_band(b, sr))
        .collect();
    freqs_hz
        .iter()
        .map(|&f| {
            let mut mag = 1.0_f32;
            for c in &coeffs {
                mag *= c.magnitude_at(f, sr);
            }
            20.0 * mag.max(1e-6).log10()
        })
        .collect()
}
