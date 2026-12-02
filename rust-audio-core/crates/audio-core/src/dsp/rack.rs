use crate::dsp::dynamics::{
    lin_to_db, CompressorConfig, GateConfig, LimiterConfig, LookaheadLimiter, NoiseGate,
    StereoCompressor,
};
use crate::dsp::eq::{default_eq_bands, EqBandConfig, EqBandKind, ParametricEq5};
use crate::dsp::lufs::LiveLufsMeter;
use crate::dsp::noise_reduction::{AtomicNoiseProfile, SpectralNoiseReducer};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FxRackConfig {
    pub eq_enabled: bool,
    pub eq_bands: Vec<EqBandConfig>,
    pub gate: GateConfig,
    pub compressor: CompressorConfig,
    pub limiter: LimiterConfig,
    pub nr_enabled: bool,
    pub nr_attenuation_db: f32,
    pub nr_has_profile: bool,
}

impl Default for FxRackConfig {
    fn default() -> Self {
        Self {
            eq_enabled: false,
            eq_bands: default_eq_bands().to_vec(),
            gate: GateConfig::default(),
            compressor: CompressorConfig::default(),
            limiter: LimiterConfig::default(),
            nr_enabled: false,
            nr_attenuation_db: 12.0,
            nr_has_profile: false,
        }
    }
}

#[derive(Default)]
struct AtomicEqBand {
    kind: AtomicU32,
    freq_bits: AtomicU32,
    gain_bits: AtomicU32,
    q_bits: AtomicU32,
}

impl AtomicEqBand {
    fn new(band: EqBandConfig) -> Self {
        Self {
            kind: AtomicU32::new(kind_to_u32(band.kind)),
            freq_bits: AtomicU32::new(band.freq_hz.to_bits()),
            gain_bits: AtomicU32::new(band.gain_db.to_bits()),
            q_bits: AtomicU32::new(band.q.to_bits()),
        }
    }

    #[inline]
    fn store(&self, band: EqBandConfig) {
        self.kind.store(kind_to_u32(band.kind), Ordering::Relaxed);
        self.freq_bits.store(band.freq_hz.to_bits(), Ordering::Relaxed);
        self.gain_bits.store(band.gain_db.to_bits(), Ordering::Relaxed);
        self.q_bits.store(band.q.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load(&self) -> EqBandConfig {
        EqBandConfig {
            kind: u32_to_kind(self.kind.load(Ordering::Relaxed)),
            freq_hz: f32::from_bits(self.freq_bits.load(Ordering::Relaxed)),
            gain_db: f32::from_bits(self.gain_bits.load(Ordering::Relaxed)),
            q: f32::from_bits(self.q_bits.load(Ordering::Relaxed)),
        }
    }
}

/// Lock-free atomic FX parameters read directly by the real-time audio thread.
pub struct AtomicFxParams {
    pub eq_enabled: AtomicBool,
    eq_bands: [AtomicEqBand; 5],

    pub gate_enabled: AtomicBool,
    pub gate_thresh_bits: AtomicU32,
    pub gate_attack_bits: AtomicU32,
    pub gate_release_bits: AtomicU32,

    pub comp_enabled: AtomicBool,
    pub comp_thresh_bits: AtomicU32,
    pub comp_ratio_bits: AtomicU32,
    pub comp_attack_bits: AtomicU32,
    pub comp_release_bits: AtomicU32,
    pub comp_makeup_bits: AtomicU32,

    pub limiter_enabled: AtomicBool,
    pub limiter_ceiling_bits: AtomicU32,
    pub limiter_lookahead_bits: AtomicU32,

    pub nr_enabled: AtomicBool,
    pub nr_atten_bits: AtomicU32,
    pub noise_profile: Arc<AtomicNoiseProfile>,
}

impl AtomicFxParams {
    pub fn new() -> Arc<Self> {
        let defs = default_eq_bands();
        let def_cfg = FxRackConfig::default();
        Arc::new(Self {
            eq_enabled: AtomicBool::new(def_cfg.eq_enabled),
            eq_bands: [
                AtomicEqBand::new(defs[0]),
                AtomicEqBand::new(defs[1]),
                AtomicEqBand::new(defs[2]),
                AtomicEqBand::new(defs[3]),
                AtomicEqBand::new(defs[4]),
            ],
            gate_enabled: AtomicBool::new(def_cfg.gate.enabled),
            gate_thresh_bits: AtomicU32::new(def_cfg.gate.threshold_db.to_bits()),
            gate_attack_bits: AtomicU32::new(def_cfg.gate.attack_ms.to_bits()),
            gate_release_bits: AtomicU32::new(def_cfg.gate.release_ms.to_bits()),
            comp_enabled: AtomicBool::new(def_cfg.compressor.enabled),
            comp_thresh_bits: AtomicU32::new(def_cfg.compressor.threshold_db.to_bits()),
            comp_ratio_bits: AtomicU32::new(def_cfg.compressor.ratio.to_bits()),
            comp_attack_bits: AtomicU32::new(def_cfg.compressor.attack_ms.to_bits()),
            comp_release_bits: AtomicU32::new(def_cfg.compressor.release_ms.to_bits()),
            comp_makeup_bits: AtomicU32::new(def_cfg.compressor.makeup_db.to_bits()),
            limiter_enabled: AtomicBool::new(def_cfg.limiter.enabled),
            limiter_ceiling_bits: AtomicU32::new(def_cfg.limiter.ceiling_db.to_bits()),
            limiter_lookahead_bits: AtomicU32::new(def_cfg.limiter.lookahead_ms.to_bits()),
            nr_enabled: AtomicBool::new(def_cfg.nr_enabled),
            nr_atten_bits: AtomicU32::new(def_cfg.nr_attenuation_db.to_bits()),
            noise_profile: AtomicNoiseProfile::new(),
        })
    }

    pub fn store_config(&self, cfg: &FxRackConfig) {
        self.eq_enabled.store(cfg.eq_enabled, Ordering::Relaxed);
        for (i, band) in cfg.eq_bands.iter().take(5).enumerate() {
            self.eq_bands[i].store(*band);
        }
        self.gate_enabled.store(cfg.gate.enabled, Ordering::Relaxed);
        self.gate_thresh_bits.store(cfg.gate.threshold_db.to_bits(), Ordering::Relaxed);
        self.gate_attack_bits.store(cfg.gate.attack_ms.to_bits(), Ordering::Relaxed);
        self.gate_release_bits.store(cfg.gate.release_ms.to_bits(), Ordering::Relaxed);

        self.comp_enabled.store(cfg.compressor.enabled, Ordering::Relaxed);
        self.comp_thresh_bits.store(cfg.compressor.threshold_db.to_bits(), Ordering::Relaxed);
        self.comp_ratio_bits.store(cfg.compressor.ratio.to_bits(), Ordering::Relaxed);
        self.comp_attack_bits.store(cfg.compressor.attack_ms.to_bits(), Ordering::Relaxed);
        self.comp_release_bits.store(cfg.compressor.release_ms.to_bits(), Ordering::Relaxed);
        self.comp_makeup_bits.store(cfg.compressor.makeup_db.to_bits(), Ordering::Relaxed);

        self.limiter_enabled.store(cfg.limiter.enabled, Ordering::Relaxed);
        self.limiter_ceiling_bits.store(cfg.limiter.ceiling_db.to_bits(), Ordering::Relaxed);
        self.limiter_lookahead_bits.store(cfg.limiter.lookahead_ms.to_bits(), Ordering::Relaxed);

        self.nr_enabled.store(cfg.nr_enabled, Ordering::Relaxed);
        self.nr_atten_bits.store(cfg.nr_attenuation_db.to_bits(), Ordering::Relaxed);
    }

    pub fn load_config(&self) -> FxRackConfig {
        FxRackConfig {
            eq_enabled: self.eq_enabled.load(Ordering::Relaxed),
            eq_bands: self.load_eq_bands().to_vec(),
            gate: self.load_gate(),
            compressor: self.load_comp(),
            limiter: self.load_limiter(),
            nr_enabled: self.nr_enabled.load(Ordering::Relaxed),
            nr_attenuation_db: f32::from_bits(self.nr_atten_bits.load(Ordering::Relaxed)),
            nr_has_profile: self.noise_profile.has_profile.load(Ordering::Acquire),
        }
    }

    #[inline]
    pub fn load_eq_bands(&self) -> [EqBandConfig; 5] {
        [
            self.eq_bands[0].load(),
            self.eq_bands[1].load(),
            self.eq_bands[2].load(),
            self.eq_bands[3].load(),
            self.eq_bands[4].load(),
        ]
    }

    #[inline]
    pub fn load_gate(&self) -> GateConfig {
        GateConfig {
            enabled: self.gate_enabled.load(Ordering::Relaxed),
            threshold_db: f32::from_bits(self.gate_thresh_bits.load(Ordering::Relaxed)),
            attack_ms: f32::from_bits(self.gate_attack_bits.load(Ordering::Relaxed)),
            release_ms: f32::from_bits(self.gate_release_bits.load(Ordering::Relaxed)),
        }
    }

    #[inline]
    pub fn load_comp(&self) -> CompressorConfig {
        CompressorConfig {
            enabled: self.comp_enabled.load(Ordering::Relaxed),
            threshold_db: f32::from_bits(self.comp_thresh_bits.load(Ordering::Relaxed)),
            ratio: f32::from_bits(self.comp_ratio_bits.load(Ordering::Relaxed)),
            attack_ms: f32::from_bits(self.comp_attack_bits.load(Ordering::Relaxed)),
            release_ms: f32::from_bits(self.comp_release_bits.load(Ordering::Relaxed)),
            makeup_db: f32::from_bits(self.comp_makeup_bits.load(Ordering::Relaxed)),
        }
    }

    #[inline]
    pub fn load_limiter(&self) -> LimiterConfig {
        LimiterConfig {
            enabled: self.limiter_enabled.load(Ordering::Relaxed),
            ceiling_db: f32::from_bits(self.limiter_ceiling_bits.load(Ordering::Relaxed)),
            lookahead_ms: f32::from_bits(self.limiter_lookahead_bits.load(Ordering::Relaxed)),
        }
    }
}

/// Lock-free metering telemetry published by the real-time audio callback.
pub struct AtomicMeterState {
    pub peak_left_db: AtomicU32,
    pub peak_right_db: AtomicU32,
    pub rms_left_db: AtomicU32,
    pub rms_right_db: AtomicU32,
    pub comp_gr_db: AtomicU32,
    pub momentary_lufs: AtomicU32,
    pub integrated_lufs: AtomicU32,
    pub true_peak_db: AtomicU32,
    pub xrun_count: AtomicU32,
}

impl AtomicMeterState {
    pub fn new() -> Arc<Self> {
        let neg96 = (-96.0_f32).to_bits();
        let neg70 = (-70.0_f32).to_bits();
        Arc::new(Self {
            peak_left_db: AtomicU32::new(neg96),
            peak_right_db: AtomicU32::new(neg96),
            rms_left_db: AtomicU32::new(neg96),
            rms_right_db: AtomicU32::new(neg96),
            comp_gr_db: AtomicU32::new(0.0_f32.to_bits()),
            momentary_lufs: AtomicU32::new(neg70),
            integrated_lufs: AtomicU32::new(neg70),
            true_peak_db: AtomicU32::new(neg96),
            xrun_count: AtomicU32::new(0),
        })
    }

    pub fn decay_to_silence(&self) {
        let neg96 = (-96.0_f32).to_bits();
        self.peak_left_db.store(neg96, Ordering::Relaxed);
        self.peak_right_db.store(neg96, Ordering::Relaxed);
        self.rms_left_db.store(neg96, Ordering::Relaxed);
        self.rms_right_db.store(neg96, Ordering::Relaxed);
        self.comp_gr_db.store(0.0_f32.to_bits(), Ordering::Relaxed);
    }
}

/// Pre-allocated zero-allocation 32-bit float DSP FX Rack processor.
pub struct FxRackProcessor {
    eq: ParametricEq5,
    gate: NoiseGate,
    comp: StereoCompressor,
    limiter: LookaheadLimiter,
    nr: SpectralNoiseReducer,
    lufs: LiveLufsMeter,
}

impl FxRackProcessor {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            eq: ParametricEq5::new(sample_rate),
            gate: NoiseGate::new(sample_rate),
            comp: StereoCompressor::new(sample_rate),
            limiter: LookaheadLimiter::new(sample_rate),
            nr: SpectralNoiseReducer::new(),
            lufs: LiveLufsMeter::new(sample_rate),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.eq.set_sample_rate(sample_rate);
        self.gate.set_sample_rate(sample_rate);
        self.comp.set_sample_rate(sample_rate);
        self.limiter.set_sample_rate(sample_rate);
        self.nr.reset();
        self.lufs.set_sample_rate(sample_rate);
    }

    pub fn reset_state(&mut self) {
        self.eq.reset();
        self.gate.reset();
        self.comp.reset();
        self.limiter.reset();
        self.nr.reset();
    }

    /// Processes interleaved stereo audio in-place with ZERO heap allocations and ZERO locks.
    #[inline]
    pub fn process_inplace(
        &mut self,
        interleaved: &mut [f32],
        params: &AtomicFxParams,
        meters: Option<&AtomicMeterState>,
    ) {
        // 1. Spectral Noise Reduction
        let nr_en = params.nr_enabled.load(Ordering::Relaxed);
        if nr_en {
            let atten = f32::from_bits(params.nr_atten_bits.load(Ordering::Relaxed));
            self.nr.process_inplace(interleaved, true, atten, &params.noise_profile);
        }

        // 2. Noise Gate
        let gate_cfg = params.load_gate();
        if gate_cfg.enabled {
            self.gate.process_inplace(interleaved, &gate_cfg);
        }

        // 3. 5-Band Parametric EQ
        if params.eq_enabled.load(Ordering::Relaxed) {
            let bands = params.load_eq_bands();
            self.eq.process_inplace(interleaved, &bands);
        }

        // 4. Stereo Compressor
        let comp_cfg = params.load_comp();
        let gr_db = if comp_cfg.enabled {
            self.comp.process_inplace(interleaved, &comp_cfg)
        } else {
            0.0
        };

        // 5. True-Peak Lookahead Brickwall Limiter
        let lim_cfg = params.load_limiter();
        if lim_cfg.enabled {
            self.limiter.process_inplace(interleaved, &lim_cfg);
        }

        // Sanitize any NaN/Inf edge cases before hardware DAC / export sink
        let mut peak_l = 0.0_f32;
        let mut peak_r = 0.0_f32;
        let mut sq_l = 0.0_f32;
        let mut sq_r = 0.0_f32;
        let frames = (interleaved.len() / 2).max(1);

        for frame in interleaved.chunks_exact_mut(2) {
            let l = if frame[0].is_finite() { frame[0].clamp(-4.0, 4.0) } else { 0.0 };
            let r = if frame[1].is_finite() { frame[1].clamp(-4.0, 4.0) } else { 0.0 };
            frame[0] = l;
            frame[1] = r;
            let al = l.abs();
            let ar = r.abs();
            if al > peak_l { peak_l = al; }
            if ar > peak_r { peak_r = ar; }
            sq_l += l * l;
            sq_r += r * r;
        }

        if let Some(m) = meters {
            self.lufs.process_block(interleaved);
            let rms_l = (sq_l / frames as f32).sqrt();
            let rms_r = (sq_r / frames as f32).sqrt();
            m.peak_left_db.store(lin_to_db(peak_l).to_bits(), Ordering::Relaxed);
            m.peak_right_db.store(lin_to_db(peak_r).to_bits(), Ordering::Relaxed);
            m.rms_left_db.store(lin_to_db(rms_l).to_bits(), Ordering::Relaxed);
            m.rms_right_db.store(lin_to_db(rms_r).to_bits(), Ordering::Relaxed);
            m.comp_gr_db.store(gr_db.to_bits(), Ordering::Relaxed);
            m.momentary_lufs.store(self.lufs.momentary_lufs.to_bits(), Ordering::Relaxed);
            m.integrated_lufs.store(self.lufs.integrated_lufs.to_bits(), Ordering::Relaxed);
            m.true_peak_db.store(self.lufs.true_peak_db.to_bits(), Ordering::Relaxed);
        }
    }
}

fn kind_to_u32(k: EqBandKind) -> u32 {
    match k {
        EqBandKind::LowShelf => 0,
        EqBandKind::Peaking => 1,
        EqBandKind::HighShelf => 2,
    }
}

fn u32_to_kind(v: u32) -> EqBandKind {
    match v {
        0 => EqBandKind::LowShelf,
        2 => EqBandKind::HighShelf,
        _ => EqBandKind::Peaking,
    }
}
