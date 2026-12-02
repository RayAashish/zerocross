use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

pub const NR_FFT_SIZE: usize = 1024;
pub const NR_HOP_SIZE: usize = 256;
pub const NR_BINS: usize = NR_FFT_SIZE / 2 + 1;

/// Lock-free shared noise profile captured from a quiet/room-tone section.
pub struct AtomicNoiseProfile {
    pub has_profile: AtomicBool,
    bins: Box<[AtomicU32; NR_BINS]>,
}

impl AtomicNoiseProfile {
    pub fn new() -> Arc<Self> {
        let vec: Vec<AtomicU32> = (0..NR_BINS)
            .map(|_| AtomicU32::new(0.0005_f32.to_bits()))
            .collect();
        let boxed: Box<[AtomicU32; NR_BINS]> = vec.into_boxed_slice().try_into().unwrap();
        Arc::new(Self {
            has_profile: AtomicBool::new(false),
            bins: boxed,
        })
    }

    pub fn store_profile(&self, magnitudes: &[f32; NR_BINS]) {
        for i in 0..NR_BINS {
            self.bins[i].store(magnitudes[i].max(1e-6).to_bits(), Ordering::Relaxed);
        }
        self.has_profile.store(true, Ordering::Release);
    }

    #[inline]
    pub fn load_bin(&self, bin: usize) -> f32 {
        f32::from_bits(self.bins[bin].load(Ordering::Relaxed))
    }

    pub fn clear(&self) {
        self.has_profile.store(false, Ordering::Release);
    }
}

/// Captures an average STFT magnitude profile from interleaved stereo samples `[start..end]`.
pub fn capture_noise_profile_from_interleaved(interleaved: &[f32]) -> [f32; NR_BINS] {
    let total_frames = interleaved.len() / 2;
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(NR_FFT_SIZE);
    let mut scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
    let mut buf = vec![Complex::default(); NR_FFT_SIZE];
    let window = hann_window(NR_FFT_SIZE);

    let mut accum = [0.0_f64; NR_BINS];
    let mut frames_counted = 0usize;

    let mut pos = 0usize;
    while pos + NR_FFT_SIZE <= total_frames {
        for i in 0..NR_FFT_SIZE {
            let idx = (pos + i) * 2;
            let mono = 0.5 * (interleaved[idx] + interleaved[idx + 1]);
            buf[i] = Complex::new(mono * window[i], 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        for b in 0..NR_BINS {
            accum[b] += buf[b].norm() as f64;
        }
        frames_counted += 1;
        pos += NR_HOP_SIZE;
    }

    let mut profile = [0.0005_f32; NR_BINS];
    if frames_counted > 0 {
        for b in 0..NR_BINS {
            profile[b] = (accum[b] / frames_counted as f64) as f32;
        }
    }
    profile
}

/// Zero-allocation real-time STFT Overlap-Add Spectral Noise Reducer.
pub struct SpectralNoiseReducer {
    fwd_fft: Arc<dyn Fft<f32>>,
    inv_fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    fft_buf_l: Vec<Complex<f32>>,
    fft_buf_r: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    in_ring_l: Vec<f32>,
    in_ring_r: Vec<f32>,
    out_accum_l: Vec<f32>,
    out_accum_r: Vec<f32>,
    prev_gains_l: Vec<f32>,
    prev_gains_r: Vec<f32>,
    ring_pos: usize,
    hop_counter: usize,
    cola_norm: f32,
}

impl SpectralNoiseReducer {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fwd_fft = planner.plan_fft_forward(NR_FFT_SIZE);
        let inv_fft = planner.plan_fft_inverse(NR_FFT_SIZE);
        let scratch_len = fwd_fft
            .get_inplace_scratch_len()
            .max(inv_fft.get_inplace_scratch_len());

        // 75% overlap Hann window squared sum = 1.5; sqrt-Hann analysis+synthesis sums to 1.5
        let win = sqrt_hann_window(NR_FFT_SIZE);
        // COLA scaling: (1 / NR_FFT_SIZE) for inverse FFT * (2 / 3) for 75% overlap Hann
        let cola_norm = (1.0 / NR_FFT_SIZE as f32) * (1.0 / 1.5);

        Self {
            fwd_fft,
            inv_fft,
            window: win,
            fft_buf_l: vec![Complex::default(); NR_FFT_SIZE],
            fft_buf_r: vec![Complex::default(); NR_FFT_SIZE],
            scratch: vec![Complex::default(); scratch_len],
            in_ring_l: vec![0.0; NR_FFT_SIZE],
            in_ring_r: vec![0.0; NR_FFT_SIZE],
            out_accum_l: vec![0.0; NR_FFT_SIZE],
            out_accum_r: vec![0.0; NR_FFT_SIZE],
            prev_gains_l: vec![1.0; NR_BINS],
            prev_gains_r: vec![1.0; NR_BINS],
            ring_pos: 0,
            hop_counter: 0,
            cola_norm,
        }
    }

    pub fn reset(&mut self) {
        self.in_ring_l.fill(0.0);
        self.in_ring_r.fill(0.0);
        self.out_accum_l.fill(0.0);
        self.out_accum_r.fill(0.0);
        self.prev_gains_l.fill(1.0);
        self.prev_gains_r.fill(1.0);
        self.ring_pos = 0;
        self.hop_counter = 0;
    }

    /// Processes interleaved stereo audio in-place with ZERO heap allocations.
    #[inline]
    pub fn process_inplace(
        &mut self,
        interleaved: &mut [f32],
        enabled: bool,
        attenuation_db: f32,
        profile: &AtomicNoiseProfile,
    ) {
        if !enabled {
            return;
        }
        let atten_lin = 10.0_f32.powf(-attenuation_db.clamp(0.0, 48.0) / 20.0);
        let oversub = 1.0 + (attenuation_db.clamp(0.0, 48.0) / 24.0);
        let has_prof = profile.has_profile.load(Ordering::Acquire);

        for frame in interleaved.chunks_exact_mut(2) {
            let idx = self.ring_pos;
            self.in_ring_l[idx] = frame[0];
            self.in_ring_r[idx] = frame[1];

            let out_l = self.out_accum_l[idx];
            let out_r = self.out_accum_r[idx];
            self.out_accum_l[idx] = 0.0;
            self.out_accum_r[idx] = 0.0;

            frame[0] = out_l;
            frame[1] = out_r;

            self.ring_pos = (idx + 1) % NR_FFT_SIZE;
            self.hop_counter += 1;

            if self.hop_counter >= NR_HOP_SIZE {
                self.hop_counter = 0;
                self.process_stft_frame(atten_lin, oversub, has_prof, profile);
            }
        }
    }

    fn process_stft_frame(
        &mut self,
        min_gain: f32,
        oversub: f32,
        has_profile: bool,
        profile: &AtomicNoiseProfile,
    ) {
        let start = self.ring_pos;
        for i in 0..NR_FFT_SIZE {
            let r_idx = (start + i) % NR_FFT_SIZE;
            let w = self.window[i];
            self.fft_buf_l[i] = Complex::new(self.in_ring_l[r_idx] * w, 0.0);
            self.fft_buf_r[i] = Complex::new(self.in_ring_r[r_idx] * w, 0.0);
        }

        self.fwd_fft
            .process_with_scratch(&mut self.fft_buf_l, &mut self.scratch);
        self.fwd_fft
            .process_with_scratch(&mut self.fft_buf_r, &mut self.scratch);

        for b in 0..NR_BINS {
            let noise_mag = if has_profile {
                profile.load_bin(b) * oversub
            } else {
                0.002 * oversub
            };

            // Left channel gain with temporal smoothing to avoid musical noise
            let mag_l = self.fft_buf_l[b].norm();
            let raw_gl = if mag_l > 1e-7 {
                (1.0 - (noise_mag / mag_l)).clamp(min_gain, 1.0)
            } else {
                min_gain
            };
            let gl = 0.65 * self.prev_gains_l[b] + 0.35 * raw_gl;
            self.prev_gains_l[b] = gl;

            // Right channel gain
            let mag_r = self.fft_buf_r[b].norm();
            let raw_gr = if mag_r > 1e-7 {
                (1.0 - (noise_mag / mag_r)).clamp(min_gain, 1.0)
            } else {
                min_gain
            };
            let gr = 0.65 * self.prev_gains_r[b] + 0.35 * raw_gr;
            self.prev_gains_r[b] = gr;

            self.fft_buf_l[b] *= gl;
            self.fft_buf_r[b] *= gr;
            if b > 0 && b < NR_FFT_SIZE / 2 {
                let conj_idx = NR_FFT_SIZE - b;
                self.fft_buf_l[conj_idx] *= gl;
                self.fft_buf_r[conj_idx] *= gr;
            }
        }

        self.inv_fft
            .process_with_scratch(&mut self.fft_buf_l, &mut self.scratch);
        self.inv_fft
            .process_with_scratch(&mut self.fft_buf_r, &mut self.scratch);

        for i in 0..NR_FFT_SIZE {
            let r_idx = (start + i) % NR_FFT_SIZE;
            let scale = self.window[i] * self.cola_norm;
            self.out_accum_l[r_idx] += self.fft_buf_l[i].re * scale;
            self.out_accum_r[r_idx] += self.fft_buf_r[i].re * scale;
        }
    }
}

fn hann_window(len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / len as f32).cos()))
        .collect()
}

fn sqrt_hann_window(len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| (0.5 * (1.0 - (2.0 * PI * i as f32 / len as f32).cos())).sqrt())
        .collect()
}
