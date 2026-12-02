use crate::autocut::segmenter::CutRegion;
use crate::cache::MmapSource;
use crate::dsp::rack::{AtomicFxParams, AtomicMeterState, FxRackProcessor};
use crate::edl::{merge_intervals, EdlState};
use rtrb::Consumer;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

pub const PACKET_FRAMES: usize = 128;
pub const RING_PACKET_CAPACITY: usize = 256; // 256 * 128 = 32,768 frames (~680ms @ 48kHz)

#[derive(Clone, Copy)]
pub struct AudioPacket {
    pub generation: u64,
    pub playhead_sample: u64,
    pub frames_valid: u16,
    pub end_of_stream: bool,
    pub samples: [f32; PACKET_FRAMES * 2],
}

impl Default for AudioPacket {
    fn default() -> Self {
        Self {
            generation: 0,
            playhead_sample: 0,
            frames_valid: 0,
            end_of_stream: false,
            samples: [0.0; PACKET_FRAMES * 2],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AutoCutPreviewMap {
    /// Sorted, merged active cut intervals `[start, end)` in timeline samples.
    pub skip_intervals: Vec<(u64, u64)>,
    pub micro_crossfade_samples: u64,
}

impl AutoCutPreviewMap {
    pub fn from_regions(regions: &[CutRegion], micro_crossfade_samples: u64) -> Self {
        let raw: Vec<(u64, u64)> = regions
            .iter()
            .filter(|r| !r.excluded_keep && r.end_sample > r.start_sample)
            .map(|r| (r.start_sample, r.end_sample))
            .collect();
        Self {
            skip_intervals: merge_intervals(&raw),
            micro_crossfade_samples,
        }
    }

    /// If `sample` falls inside a skipped cut region, returns `Some((jump_target, pre_cut_tail_sample))`.
    #[inline]
    pub fn check_skip(&self, sample: u64) -> Option<(u64, u64)> {
        let idx = self
            .skip_intervals
            .partition_point(|&(s, _)| s <= sample);
        if idx == 0 {
            return None;
        }
        let (s, e) = self.skip_intervals[idx - 1];
        if sample < e {
            Some((e, s))
        } else {
            None
        }
    }
}

/// Lock-free atomic playback coordination shared between UI/controller, prefetch thread, and Oboe callback.
pub struct PlaybackSharedControl {
    pub is_playing: AtomicBool,
    pub skip_preview_enabled: AtomicBool,
    pub seek_generation: AtomicU64,
    pub seek_target_sample: AtomicU64,
    pub playhead_sample: AtomicU64,
    pub total_timeline_samples: AtomicU64,
    pub output_sample_rate: AtomicU32,
    pub duck_gain_bits: AtomicU32,
    pub stream_restart_needed: AtomicBool,
}

impl PlaybackSharedControl {
    pub fn new(sample_rate: u32) -> Arc<Self> {
        Arc::new(Self {
            is_playing: AtomicBool::new(false),
            skip_preview_enabled: AtomicBool::new(false),
            seek_generation: AtomicU64::new(1),
            seek_target_sample: AtomicU64::new(0),
            playhead_sample: AtomicU64::new(0),
            total_timeline_samples: AtomicU64::new(0),
            output_sample_rate: AtomicU32::new(sample_rate.max(8000)),
            duck_gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            stream_restart_needed: AtomicBool::new(false),
        })
    }

    pub fn trigger_seek(&self, target_sample: u64) {
        self.seek_target_sample.store(target_sample, Ordering::Release);
        self.playhead_sample.store(target_sample, Ordering::Release);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn bump_generation_at_current_playhead(&self) {
        let cur = self.playhead_sample.load(Ordering::Acquire);
        self.seek_target_sample.store(cur, Ordering::Release);
        self.seek_generation.fetch_add(1, Ordering::AcqRel);
    }
}

/// Owned exclusively by the real-time audio callback thread.
/// Strictly zero heap allocations, zero locks, zero file I/O, zero JNI calls.
pub struct RealtimeCallbackRenderer {
    consumer: Consumer<AudioPacket>,
    fx: FxRackProcessor,
    fx_params: Arc<AtomicFxParams>,
    meters: Arc<AtomicMeterState>,
    ctrl: Arc<PlaybackSharedControl>,
    pending_pkt: AudioPacket,
    pending_has_data: bool,
    pending_pos: usize,
    last_seen_gen: u64,
}

impl RealtimeCallbackRenderer {
    pub fn new(
        consumer: Consumer<AudioPacket>,
        sample_rate: u32,
        fx_params: Arc<AtomicFxParams>,
        meters: Arc<AtomicMeterState>,
        ctrl: Arc<PlaybackSharedControl>,
    ) -> Self {
        Self {
            consumer,
            fx: FxRackProcessor::new(sample_rate),
            fx_params,
            meters,
            ctrl,
            pending_pkt: AudioPacket::default(),
            pending_has_data: false,
            pending_pos: 0,
            last_seen_gen: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.fx.set_sample_rate(sample_rate);
    }

    pub fn replace_consumer(&mut self, consumer: Consumer<AudioPacket>) {
        self.consumer = consumer;
        self.pending_has_data = false;
        self.pending_pos = 0;
    }

    /// Renders `out_interleaved` (length = `frames * 2`).
    /// Guaranteed 0 heap allocations, 0 locks, 0 syscalls.
    #[inline]
    pub fn render_callback_frames(&mut self, out_interleaved: &mut [f32]) {
        let total_frames = out_interleaved.len() / 2;
        if total_frames == 0 {
            return;
        }

        let current_gen = self.ctrl.seek_generation.load(Ordering::Acquire);
        if current_gen != self.last_seen_gen {
            self.last_seen_gen = current_gen;
            self.pending_has_data = false;
            self.pending_pos = 0;
            self.fx.reset_state();
        }

        if !self.ctrl.is_playing.load(Ordering::Acquire) {
            out_interleaved.fill(0.0);
            self.meters.decay_to_silence();
            return;
        }

        let mut written_frames = 0usize;
        let mut hit_eos = false;
        let mut underrun = false;

        while written_frames < total_frames {
            if !self.pending_has_data || self.pending_pos >= self.pending_pkt.frames_valid as usize {
                self.pending_has_data = false;
                // Pop next packet matching current_gen, dropping stale generation packets in O(1)
                let mut found = false;
                for _ in 0..RING_PACKET_CAPACITY {
                    match self.consumer.pop() {
                        Ok(pkt) => {
                            if pkt.generation == current_gen {
                                self.pending_pkt = pkt;
                                self.pending_pos = 0;
                                self.pending_has_data = true;
                                found = true;
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if !found {
                    underrun = true;
                    break;
                }
            }

            let avail = (self.pending_pkt.frames_valid as usize).saturating_sub(self.pending_pos);
            if avail == 0 {
                if self.pending_pkt.end_of_stream {
                    hit_eos = true;
                    break;
                }
                self.pending_has_data = false;
                continue;
            }

            let take = avail.min(total_frames - written_frames);
            let src_start = self.pending_pos * 2;
            let dst_start = written_frames * 2;
            out_interleaved[dst_start..dst_start + take * 2]
                .copy_from_slice(&self.pending_pkt.samples[src_start..src_start + take * 2]);

            let cur_playhead = self.pending_pkt.playhead_sample + (self.pending_pos + take) as u64;
            self.ctrl.playhead_sample.store(cur_playhead, Ordering::Release);

            self.pending_pos += take;
            written_frames += take;

            if self.pending_pos >= self.pending_pkt.frames_valid as usize && self.pending_pkt.end_of_stream {
                hit_eos = true;
                break;
            }
        }

        if written_frames < total_frames {
            out_interleaved[written_frames * 2..].fill(0.0);
            if hit_eos {
                self.ctrl.is_playing.store(false, Ordering::Release);
            } else if underrun {
                self.meters.xrun_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        // Apply real-time 32-bit FX rack (strictly zero-allocation)
        self.fx
            .process_inplace(out_interleaved, &self.fx_params, Some(&self.meters));

        // Apply transient AudioFocus ducking gain if active
        let duck_gain = f32::from_bits(self.ctrl.duck_gain_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        if (duck_gain - 1.0).abs() > 1e-4 {
            for s in out_interleaved.iter_mut() {
                *s *= duck_gain;
            }
        }
    }
}

/// Evaluates a single stereo frame from the EDL + sources + micro-crossfades at `timeline_sample`.
#[inline]
pub fn sample_edl_frame(
    edl: &EdlState,
    sources: &HashMap<u64, Arc<MmapSource>>,
    timeline_sample: u64,
) -> (f32, f32) {
    let Some((_clip_idx, src_sample, gain, xfade_opt)) = edl.sample_instructions_at(timeline_sample) else {
        return (0.0, 0.0);
    };
    let clip = &edl.clips[_clip_idx];
    let Some(src) = sources.get(&clip.source_id) else {
        return (0.0, 0.0);
    };
    let (l, r) = src.read_frame(src_sample);
    let mut out_l = l * gain;
    let mut out_r = r * gain;

    if let Some((prev_src_id, prev_sample, prev_gain)) = xfade_opt {
        if let Some(prev_src) = sources.get(&prev_src_id) {
            let (pl, pr) = prev_src.read_frame(prev_sample);
            out_l += pl * prev_gain;
            out_r += pr * prev_gain;
        }
    }
    (out_l, out_r)
}
