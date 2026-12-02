use crate::dsp::eq::BiquadCoeffs;
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LufsTarget {
    None,
    Minus14,
    Minus16,
    Minus23,
}

impl LufsTarget {
    pub fn target_lufs(&self) -> Option<f32> {
        match self {
            LufsTarget::None => None,
            LufsTarget::Minus14 => Some(-14.0),
            LufsTarget::Minus16 => Some(-16.0),
            LufsTarget::Minus23 => Some(-23.0),
        }
    }
}

/// ITU-R BS.1770-4 K-Weighting biquad pair (Stage 1 pre-filter shelf + Stage 2 RLB high-pass).
#[derive(Debug, Clone, Copy)]
struct KWeightBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
}

impl KWeightBiquad {
    fn stage1_shelf(sr: f64) -> Self {
        // Exact ITU-R BS.1770-4 analog pre-filter parameters
        let db = 3.999843853973347_f64;
        let f0 = 1681.974450955533_f64;
        let q = 0.7071752369554196_f64;
        let k = (PI * f0 / sr).tan();
        let vh = 10.0_f64.powf(db / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn stage2_highpass(sr: f64) -> Self {
        // Exact ITU-R BS.1770-4 RLB high-pass parameters
        let f0 = 38.13547087602444_f64;
        let q = 0.5003270373238773_f64;
        let k = (PI * f0 / sr).tan();
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    #[inline]
    fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = self.b1 * l - self.a1 * yl + self.z2_l;
        self.z2_l = self.b2 * l - self.a2 * yl;

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = self.b1 * r - self.a1 * yr + self.z2_r;
        self.z2_r = self.b2 * r - self.a2 * yr;
        (yl, yr)
    }
}

/// Real-time zero-allocation EBU R128 Momentary + Integrated LUFS tracker.
/// Uses fixed circular arrays of 100ms sub-blocks (4 sub-blocks = 400ms momentary window).
pub struct LiveLufsMeter {
    s1: KWeightBiquad,
    s2: KWeightBiquad,
    sub_block_frames: usize,
    cur_frames: usize,
    cur_sum_sq: f64,
    ring_100ms: [f64; 4],
    ring_idx: usize,
    ring_count: usize,
    // Histogram of gated 400ms block powers from -70 LUFS to +10 LUFS in 0.25 LU bins (320 bins)
    // Allows exact zero-allocation integrated LUFS tracking in O(1) per 100ms!
    hist_counts: [u32; 320],
    hist_energy_sum: [f64; 320],
    pub momentary_lufs: f32,
    pub integrated_lufs: f32,
    pub true_peak_db: f32,
    prev_l: [f32; 3],
    prev_r: [f32; 3],
}

impl LiveLufsMeter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000);
        let sr_f = sr as f64;
        Self {
            s1: KWeightBiquad::stage1_shelf(sr_f),
            s2: KWeightBiquad::stage2_highpass(sr_f),
            sub_block_frames: (sr as usize / 10).max(1),
            cur_frames: 0,
            cur_sum_sq: 0.0,
            ring_100ms: [0.0; 4],
            ring_idx: 0,
            ring_count: 0,
            hist_counts: [0; 320],
            hist_energy_sum: [0.0; 320],
            momentary_lufs: -70.0,
            integrated_lufs: -70.0,
            true_peak_db: -96.0,
            prev_l: [0.0; 3],
            prev_r: [0.0; 3],
        }
    }

    pub fn set_sample_rate(&mut self, sr: u32) {
        *self = Self::new(sr);
    }

    pub fn reset_integrated(&mut self) {
        self.s1.reset();
        self.s2.reset();
        self.cur_frames = 0;
        self.cur_sum_sq = 0.0;
        self.ring_100ms = [0.0; 4];
        self.ring_idx = 0;
        self.ring_count = 0;
        self.hist_counts = [0; 320];
        self.hist_energy_sum = [0.0; 320];
        self.momentary_lufs = -70.0;
        self.integrated_lufs = -70.0;
        self.true_peak_db = -96.0;
    }

    #[inline]
    pub fn process_block(&mut self, interleaved: &[f32]) {
        let mut block_tp = 1e-6_f32;
        for frame in interleaved.chunks_exact(2) {
            let l = frame[0];
            let r = frame[1];
            let tp_l = catmull_peak(&self.prev_l, l);
            let tp_r = catmull_peak(&self.prev_r, r);
            self.prev_l = [self.prev_l[1], self.prev_l[2], l];
            self.prev_r = [self.prev_r[1], self.prev_r[2], r];
            block_tp = block_tp.max(tp_l).max(tp_r);

            let (kl, kr) = self.s1.process_stereo(l as f64, r as f64);
            let (kl, kr) = self.s2.process_stereo(kl, kr);
            self.cur_sum_sq += kl * kl + kr * kr;
            self.cur_frames += 1;

            if self.cur_frames >= self.sub_block_frames {
                let mean_100ms = self.cur_sum_sq / self.cur_frames as f64;
                self.cur_sum_sq = 0.0;
                self.cur_frames = 0;

                self.ring_100ms[self.ring_idx] = mean_100ms;
                self.ring_idx = (self.ring_idx + 1) % 4;
                if self.ring_count < 4 {
                    self.ring_count += 1;
                }

                if self.ring_count == 4 {
                    let block_energy =
                        0.25 * (self.ring_100ms[0] + self.ring_100ms[1] + self.ring_100ms[2] + self.ring_100ms[3]);
                    let lufs = energy_to_lufs(block_energy);
                    self.momentary_lufs = lufs as f32;

                    if lufs >= -70.0 {
                        let bin = (((lufs + 70.0) * 4.0).floor() as isize).clamp(0, 319) as usize;
                        self.hist_counts[bin] = self.hist_counts[bin].saturating_add(1);
                        self.hist_energy_sum[bin] += block_energy;
                        self.integrated_lufs = compute_gated_lufs_from_hist(&self.hist_counts, &self.hist_energy_sum);
                    }
                }
            }
        }
        let tp_db = 20.0 * block_tp.log10();
        // Smooth decay for live meter readout while tracking peaks instantaneously
        if tp_db > self.true_peak_db {
            self.true_peak_db = tp_db;
        } else {
            self.true_peak_db = 0.90 * self.true_peak_db + 0.10 * tp_db;
        }
    }
}

/// Offline exact ITU-R BS.1770-4 / EBU R128 measurement over an interleaved stereo f32 buffer.
/// Returns `(integrated_lufs, true_peak_dbtp)`.
pub fn measure_integrated_lufs_and_true_peak(interleaved: &[f32], sample_rate: u32) -> (f32, f32) {
    let sr = sample_rate.max(8000) as f64;
    let total_frames = interleaved.len() / 2;
    if total_frames == 0 {
        return (-70.0, -96.0);
    }

    let mut s1 = KWeightBiquad::stage1_shelf(sr);
    let mut s2 = KWeightBiquad::stage2_highpass(sr);

    let sub_len = (sample_rate / 10).max(1) as usize; // 100 ms
    let mut sub_energies = Vec::with_capacity(total_frames / sub_len + 1);
    let mut cur_sum = 0.0_f64;
    let mut cur_n = 0usize;

    let mut max_tp = 1e-6_f32;
    let mut prev_l = [0.0_f32; 3];
    let mut prev_r = [0.0_f32; 3];

    for frame in interleaved.chunks_exact(2) {
        let l = frame[0];
        let r = frame[1];
        max_tp = max_tp.max(catmull_peak(&prev_l, l)).max(catmull_peak(&prev_r, r));
        prev_l = [prev_l[1], prev_l[2], l];
        prev_r = [prev_r[1], prev_r[2], r];

        let (kl, kr) = s1.process_stereo(l as f64, r as f64);
        let (kl, kr) = s2.process_stereo(kl, kr);
        cur_sum += kl * kl + kr * kr;
        cur_n += 1;

        if cur_n >= sub_len {
            sub_energies.push(cur_sum / cur_n as f64);
            cur_sum = 0.0;
            cur_n = 0;
        }
    }

    // If audio is shorter than 400ms, still measure integrated energy accurately
    if sub_energies.len() < 4 {
        let total_sum = sub_energies.iter().map(|e| e * sub_len as f64).sum::<f64>() + cur_sum;
        let mean_e = total_sum / total_frames as f64;
        return (energy_to_lufs(mean_e) as f32, 20.0 * max_tp.log10());
    }

    let mut block_energies = Vec::with_capacity(sub_energies.len() - 3);
    for i in 0..=sub_energies.len() - 4 {
        let e400 = 0.25 * (sub_energies[i] + sub_energies[i + 1] + sub_energies[i + 2] + sub_energies[i + 3]);
        block_energies.push(e400);
    }

    // Step 1: Absolute gate at -70.0 LUFS
    let abs_thresh = lufs_to_energy(-70.0);
    let mut sum_abs = 0.0_f64;
    let mut cnt_abs = 0usize;
    for &e in &block_energies {
        if e >= abs_thresh {
            sum_abs += e;
            cnt_abs += 1;
        }
    }
    if cnt_abs == 0 {
        return (-70.0, 20.0 * max_tp.log10());
    }
    let ungated_lufs = energy_to_lufs(sum_abs / cnt_abs as f64);

    // Step 2: Relative gate at ungated_lufs - 10.0 LU
    let rel_thresh = lufs_to_energy(ungated_lufs - 10.0);
    let mut sum_rel = 0.0_f64;
    let mut cnt_rel = 0usize;
    for &e in &block_energies {
        if e >= abs_thresh && e >= rel_thresh {
            sum_rel += e;
            cnt_rel += 1;
        }
    }
    if cnt_rel == 0 {
        return (ungated_lufs as f32, 20.0 * max_tp.log10());
    }
    let integrated = energy_to_lufs(sum_rel / cnt_rel as f64) as f32;
    (integrated, 20.0 * max_tp.log10())
}

/// Applies EBU R128 LUFS normalization with true-peak ceiling protection (`ceiling_dbtp`, e.g. -1.0 dBTP).
pub fn normalize_buffer_to_lufs(
    interleaved: &mut [f32],
    sample_rate: u32,
    target_lufs: f32,
    ceiling_dbtp: f32,
) -> (f32, f32) {
    let (current_lufs, _) = measure_integrated_lufs_and_true_peak(interleaved, sample_rate);
    if current_lufs <= -69.5 {
        return (current_lufs, -96.0);
    }
    let gain_db = (target_lufs - current_lufs).clamp(-24.0, 24.0);
    let gain_lin = 10.0_f32.powf(gain_db / 20.0);
    let ceiling_lin = 10.0_f32.powf(ceiling_dbtp / 20.0);

    for s in interleaved.iter_mut() {
        *s *= gain_lin;
    }

    // Apply transparent brickwall lookahead limiter if normalization pushes peaks above ceiling
    let (_, post_tp) = measure_integrated_lufs_and_true_peak(interleaved, sample_rate);
    if post_tp > ceiling_dbtp {
        let mut limiter = crate::dsp::dynamics::LookaheadLimiter::new(sample_rate);
        let lim_cfg = crate::dsp::dynamics::LimiterConfig {
            enabled: true,
            ceiling_db: ceiling_dbtp,
            lookahead_ms: 3.0,
        };
        limiter.process_inplace(interleaved, &lim_cfg);
        for s in interleaved.iter_mut() {
            *s = s.clamp(-ceiling_lin, ceiling_lin);
        }
    }

    measure_integrated_lufs_and_true_peak(interleaved, sample_rate)
}

fn compute_gated_lufs_from_hist(counts: &[u32; 320], energy_sum: &[f64; 320]) -> f32 {
    let mut total_cnt = 0u64;
    let mut total_e = 0.0_f64;
    for i in 0..320 {
        total_cnt += counts[i] as u64;
        total_e += energy_sum[i];
    }
    if total_cnt == 0 {
        return -70.0;
    }
    let ungated = energy_to_lufs(total_e / total_cnt as f64);
    let rel_lufs = ungated - 10.0;
    let start_bin = (((rel_lufs + 70.0) * 4.0).floor() as isize).clamp(0, 319) as usize;
    let mut rel_cnt = 0u64;
    let mut rel_e = 0.0_f64;
    for i in start_bin..320 {
        rel_cnt += counts[i] as u64;
        rel_e += energy_sum[i];
    }
    if rel_cnt == 0 {
        ungated as f32
    } else {
        energy_to_lufs(rel_e / rel_cnt as f64) as f32
    }
}

#[inline]
fn energy_to_lufs(e: f64) -> f64 {
    -0.691 + 10.0 * e.max(1e-12).log10()
}

#[inline]
fn lufs_to_energy(lufs: f64) -> f64 {
    10.0_f64.powf((lufs + 0.691) / 10.0)
}

#[inline]
fn catmull_peak(p: &[f32; 3], x3: f32) -> f32 {
    let x0 = p[0];
    let x1 = p[1];
    let x2 = p[2];
    let mut m = x1.abs().max(x2.abs()).max(x3.abs());
    for &t in &[0.25_f32, 0.5_f32, 0.75_f32] {
        let t2 = t * t;
        let t3 = t2 * t;
        let y = 0.5
            * ((2.0 * x1)
                + (-x0 + x2) * t
                + (2.0 * x0 - 5.0 * x1 + 4.0 * x2 - x3) * t2
                + (-x0 + 3.0 * x1 - 3.0 * x2 + x3) * t3);
        m = m.max(y.abs());
    }
    m
}

// Keep reference to BiquadCoeffs unused warning clean if needed
#[allow(dead_code)]
fn _unused_marker(_: BiquadCoeffs) {}
