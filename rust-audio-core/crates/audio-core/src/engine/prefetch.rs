use crate::cache::MmapSource;
use crate::edl::EdlState;
use crate::engine::renderer::{
    sample_edl_frame, AudioPacket, AutoCutPreviewMap, PlaybackSharedControl, PACKET_FRAMES,
};
use crossbeam_channel::{Receiver, Sender};
use rtrb::Producer;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub enum PrefetchCommand {
    UpdateScene {
        edl: Arc<EdlState>,
        sources: HashMap<u64, Arc<MmapSource>>,
        preview_map: Arc<AutoCutPreviewMap>,
    },
    ReplaceProducer(Producer<AudioPacket>),
    Shutdown,
}

pub struct PrefetchController {
    cmd_tx: Sender<PrefetchCommand>,
    handle: Option<JoinHandle<()>>,
}

impl PrefetchController {
    pub fn start(
        initial_producer: Producer<AudioPacket>,
        ctrl: Arc<PlaybackSharedControl>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let handle = std::thread::Builder::new()
            .name("sonance-prefetch".to_string())
            .spawn(move || {
                prefetch_loop(initial_producer, cmd_rx, ctrl);
            })
            .expect("Failed spawning prefetch thread");

        Self {
            cmd_tx,
            handle: Some(handle),
        }
    }

    pub fn update_scene(
        &self,
        edl: Arc<EdlState>,
        sources: HashMap<u64, Arc<MmapSource>>,
        preview_map: Arc<AutoCutPreviewMap>,
    ) {
        let _ = self.cmd_tx.send(PrefetchCommand::UpdateScene {
            edl,
            sources,
            preview_map,
        });
        self.wake();
    }

    pub fn replace_producer(&self, producer: Producer<AudioPacket>) {
        let _ = self.cmd_tx.send(PrefetchCommand::ReplaceProducer(producer));
        self.wake();
    }

    pub fn wake(&self) {
        if let Some(h) = &self.handle {
            h.thread().unpark();
        }
    }
}

impl Drop for PrefetchController {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(PrefetchCommand::Shutdown);
        self.wake();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct SkipCrossfadeTail {
    pre_cut_sample: u64,
    samples_remaining: u64,
    total_xfade: u64,
}

fn prefetch_loop(
    mut producer: Producer<AudioPacket>,
    cmd_rx: Receiver<PrefetchCommand>,
    ctrl: Arc<PlaybackSharedControl>,
) {
    let mut edl = Arc::new(EdlState {
        version: 0,
        sample_rate: 48_000,
        clips: Vec::new(),
    });
    let mut sources: HashMap<u64, Arc<MmapSource>> = HashMap::new();
    let mut preview_map = Arc::new(AutoCutPreviewMap::default());

    let mut active_gen = ctrl.seek_generation.load(Ordering::Acquire);
    let mut cursor_sample = ctrl.seek_target_sample.load(Ordering::Acquire);
    let mut eos_sent_for_gen = false;
    let mut skip_xfade: Option<SkipCrossfadeTail> = None;

    // Resampler cache used only when EDL sample_rate != hardware output_sample_rate
    let mut resampler: Option<SincFixedIn<f32>> = None;
    let mut resampler_rates: (u32, u32) = (0, 0);
    let mut in_ch0 = vec![0.0_f32; PACKET_FRAMES];
    let mut in_ch1 = vec![0.0_f32; PACKET_FRAMES];
    let mut pending_resampled: Vec<f32> = Vec::with_capacity(PACKET_FRAMES * 8);

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                PrefetchCommand::UpdateScene {
                    edl: new_edl,
                    sources: new_sources,
                    preview_map: new_map,
                } => {
                    edl = new_edl;
                    sources = new_sources;
                    preview_map = new_map;
                }
                PrefetchCommand::ReplaceProducer(new_prod) => {
                    producer = new_prod;
                    eos_sent_for_gen = false;
                    pending_resampled.clear();
                    skip_xfade = None;
                }
                PrefetchCommand::Shutdown => return,
            }
        }

        let latest_gen = ctrl.seek_generation.load(Ordering::Acquire);
        if latest_gen != active_gen {
            active_gen = latest_gen;
            cursor_sample = ctrl.seek_target_sample.load(Ordering::Acquire);
            eos_sent_for_gen = false;
            pending_resampled.clear();
            skip_xfade = None;
            if let Some(r) = &mut resampler {
                r.reset();
            }
        }

        let is_playing = ctrl.is_playing.load(Ordering::Acquire);
        if !is_playing || eos_sent_for_gen || producer.is_full() {
            std::thread::park_timeout(Duration::from_millis(4));
            continue;
        }

        let total_timeline = edl.total_timeline_samples();
        let src_sr = edl.sample_rate.max(8000);
        let out_sr = ctrl.output_sample_rate.load(Ordering::Relaxed).max(8000);
        let skip_active = ctrl.skip_preview_enabled.load(Ordering::Acquire);

        if total_timeline == 0 || cursor_sample >= total_timeline {
            let pkt = AudioPacket {
                generation: active_gen,
                playhead_sample: total_timeline,
                frames_valid: 0,
                end_of_stream: true,
                samples: [0.0; PACKET_FRAMES * 2],
            };
            let _ = producer.push(pkt);
            eos_sent_for_gen = true;
            continue;
        }

        if src_sr == out_sr {
            let mut pkt = AudioPacket {
                generation: active_gen,
                playhead_sample: cursor_sample,
                frames_valid: 0,
                end_of_stream: false,
                samples: [0.0; PACKET_FRAMES * 2],
            };

            let mut filled = 0usize;
            while filled < PACKET_FRAMES {
                if cursor_sample >= total_timeline {
                    pkt.end_of_stream = true;
                    break;
                }

                if skip_active {
                    if let Some((jump_to, cut_start)) = preview_map.check_skip(cursor_sample) {
                        let xfade = preview_map.micro_crossfade_samples.max(1);
                        skip_xfade = Some(SkipCrossfadeTail {
                            pre_cut_sample: cut_start,
                            samples_remaining: xfade,
                            total_xfade: xfade,
                        });
                        cursor_sample = jump_to.min(total_timeline);
                        if cursor_sample >= total_timeline {
                            pkt.end_of_stream = true;
                            break;
                        }
                    }
                }

                let (mut l, mut r) = sample_edl_frame(&edl, &sources, cursor_sample);
                if let Some(tail) = &mut skip_xfade {
                    let elapsed = tail.total_xfade - tail.samples_remaining;
                    let t = ((elapsed as f32 + 0.5) / tail.total_xfade as f32).clamp(0.0, 1.0);
                    let angle = t * std::f32::consts::FRAC_PI_2;
                    let gain_in = angle.sin();
                    let gain_out = angle.cos();
                    let (tl, tr) = sample_edl_frame(&edl, &sources, tail.pre_cut_sample + elapsed);
                    l = l * gain_in + tl * gain_out;
                    r = r * gain_in + tr * gain_out;
                    tail.samples_remaining -= 1;
                    if tail.samples_remaining == 0 {
                        skip_xfade = None;
                    }
                }

                pkt.samples[filled * 2] = l;
                pkt.samples[filled * 2 + 1] = r;
                filled += 1;
                cursor_sample += 1;
            }
            pkt.frames_valid = filled as u16;
            if pkt.end_of_stream {
                eos_sent_for_gen = true;
            }
            let _ = producer.push(pkt);
        } else {
            // Sinc resampling via rubato in prefetch thread (zero allocations in Oboe RT callback!)
            if resampler.is_none() || resampler_rates != (src_sr, out_sr) {
                let ratio = out_sr as f64 / src_sr as f64;
                let params = SincInterpolationParameters {
                    sinc_len: 64,
                    f_cutoff: 0.92,
                    interpolation: SincInterpolationType::Linear,
                    oversampling_factor: 128,
                    window: WindowFunction::BlackmanHarris2,
                };
                resampler = SincFixedIn::<f32>::new(ratio, 2.0, params, PACKET_FRAMES, 2).ok();
                resampler_rates = (src_sr, out_sr);
            }

            while pending_resampled.len() < PACKET_FRAMES * 2 && cursor_sample < total_timeline {
                let start_pos = cursor_sample;
                for i in 0..PACKET_FRAMES {
                    if cursor_sample >= total_timeline {
                        in_ch0[i] = 0.0;
                        in_ch1[i] = 0.0;
                        continue;
                    }
                    if skip_active {
                        if let Some((jump_to, cut_start)) = preview_map.check_skip(cursor_sample) {
                            let xfade = preview_map.micro_crossfade_samples.max(1);
                            skip_xfade = Some(SkipCrossfadeTail {
                                pre_cut_sample: cut_start,
                                samples_remaining: xfade,
                                total_xfade: xfade,
                            });
                            cursor_sample = jump_to.min(total_timeline);
                        }
                    }
                    let (mut l, mut r) = sample_edl_frame(&edl, &sources, cursor_sample);
                    if let Some(tail) = &mut skip_xfade {
                        let elapsed = tail.total_xfade - tail.samples_remaining;
                        let t = ((elapsed as f32 + 0.5) / tail.total_xfade as f32).clamp(0.0, 1.0);
                        let angle = t * std::f32::consts::FRAC_PI_2;
                        let (tl, tr) =
                            sample_edl_frame(&edl, &sources, tail.pre_cut_sample + elapsed);
                        l = l * angle.sin() + tl * angle.cos();
                        r = r * angle.sin() + tr * angle.cos();
                        tail.samples_remaining -= 1;
                        if tail.samples_remaining == 0 {
                            skip_xfade = None;
                        }
                    }
                    in_ch0[i] = l;
                    in_ch1[i] = r;
                    cursor_sample += 1;
                }

                if let Some(res) = &mut resampler {
                    if let Ok(out) = res.process(&[&in_ch0[..], &in_ch1[..]], None) {
                        for k in 0..out[0].len() {
                            pending_resampled.push(out[0][k]);
                            pending_resampled.push(out[1][k]);
                        }
                    }
                } else {
                    for k in 0..PACKET_FRAMES {
                        pending_resampled.push(in_ch0[k]);
                        pending_resampled.push(in_ch1[k]);
                    }
                }
                if cursor_sample == start_pos {
                    break;
                }
            }

            let avail_frames = (pending_resampled.len() / 2).min(PACKET_FRAMES);
            let mut pkt = AudioPacket {
                generation: active_gen,
                playhead_sample: cursor_sample.saturating_sub(PACKET_FRAMES as u64),
                frames_valid: avail_frames as u16,
                end_of_stream: cursor_sample >= total_timeline && avail_frames < PACKET_FRAMES,
                samples: [0.0; PACKET_FRAMES * 2],
            };
            if avail_frames > 0 {
                let count = avail_frames * 2;
                pkt.samples[..count].copy_from_slice(&pending_resampled[..count]);
                pending_resampled.drain(..count);
            }
            if pkt.end_of_stream {
                eos_sent_for_gen = true;
            }
            let _ = producer.push(pkt);
        }
    }
}
