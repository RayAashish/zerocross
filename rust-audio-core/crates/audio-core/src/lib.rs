pub mod autocut;
pub mod cache;
pub mod dsp;
pub mod edl;
pub mod engine;
pub mod export;
pub mod mipmap;

use crate::autocut::features::SourceFeatureCache;
use crate::autocut::segmenter::{
    build_report, resegment, snap_to_zero_crossing, AutoCutConfig, AutoCutPreset, AutoCutReport,
    CutRegion,
};
use crate::autocut::vad::SileroVadRunner;
use crate::cache::{decode_with_symphonia_to_mmap, MmapSource};
use crate::dsp::eq::{evaluate_eq_curve_db, EqBandConfig};
use crate::dsp::lufs::measure_integrated_lufs_and_true_peak;
use crate::dsp::noise_reduction::capture_noise_profile_from_interleaved;
use crate::dsp::rack::{AtomicFxParams, AtomicMeterState, FxRackConfig};
use crate::edl::{ClipSegment, EdlHistory, EdlState, FadeCurve};
use crate::engine::prefetch::PrefetchController;
use crate::engine::renderer::{
    sample_edl_frame, AudioPacket, AutoCutPreviewMap, PlaybackSharedControl, RING_PACKET_CAPACITY,
};
use crate::export::{run_offline_export, ExportConfig, ExportResult};
use crate::mipmap::{query_edl_viewport, MipmapPyramid};
use jni::objects::{JByteBuffer, JClass};
use jni::sys::{jboolean, jint, jlong, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use rayon::prelude::*;
use rtrb::RingBuffer;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

#[cfg(target_os = "android")]
use crate::engine::oboe_output::OboeAudioDriver;

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum EngineError {
    #[error("I/O error: {msg}")]
    Io { msg: String },
    #[error("Decode error: {msg}")]
    Decode { msg: String },
    #[error("Unsupported format (fallback required): {msg}")]
    NeedsPlatformFallback { msg: String },
    #[error("Invalid argument: {msg}")]
    InvalidArgument { msg: String },
    #[error("Export error: {msg}")]
    Export { msg: String },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SourceSummary {
    pub source_id: u64,
    pub name: String,
    pub sample_rate: u32,
    pub original_channels: u16,
    pub total_samples: u64,
    pub duration_ms: u64,
    pub used_platform_fallback: bool,
    pub vad_model_active: bool,
    pub vad_status_message: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EdlSummary {
    pub version: u64,
    pub sample_rate: u32,
    pub total_samples: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub clip_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LoudnessSummary {
    pub integrated_lufs: f32,
    pub true_peak_db: f32,
}

pub const ENGINE_API_VERSION: &str = "1.0.0";

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EngineInfo {
    pub engine_api_version: String,
    pub rust_target_arch: String,
    pub audio_backend: String,
    pub vad_engine: String,
    pub vad_status_message: String,
    pub sample_format: String,
    pub hardware_sample_rate: u32,
}

#[uniffi::export]
pub fn engine_api_version() -> String {
    ENGINE_API_VERSION.to_string()
}

#[uniffi::export]
pub fn engine_version() -> String {
    format!("zerocross-audio-core/{}", ENGINE_API_VERSION)
}

pub fn current_rust_target_triple() -> &'static str {
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    { "aarch64-linux-android" }
    #[cfg(all(target_os = "android", target_arch = "x86_64"))]
    { "x86_64-linux-android" }
    #[cfg(all(target_os = "android", target_arch = "arm"))]
    { "armv7-linux-androideabi" }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    { "aarch64-apple-darwin" }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    { "x86_64-apple-darwin" }
    #[cfg(not(any(
        all(target_os = "android", target_arch = "aarch64"),
        all(target_os = "android", target_arch = "x86_64"),
        all(target_os = "android", target_arch = "arm"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64")
    )))]
    { std::env::consts::ARCH }
}

pub fn init_platform_logging() {
    #[cfg(target_os = "android")]
    {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("ZeroCrossCore"),
        );
    }
}

struct EngineProjectState {
    next_source_id: u64,
    active_source_id: Option<u64>,
    sources: HashMap<u64, Arc<MmapSource>>,
    mipmaps: HashMap<u64, Arc<MipmapPyramid>>,
    features: HashMap<u64, Arc<SourceFeatureCache>>,
    edl_history: EdlHistory,
    autocut_config: AutoCutConfig,
    autocut_regions: Vec<CutRegion>,
}

struct EngineRegistryEntry {
    state: Arc<RwLock<EngineProjectState>>,
    ctrl: Arc<PlaybackSharedControl>,
    meters: Arc<AtomicMeterState>,
}

static NEXT_ENGINE_ID: AtomicU64 = AtomicU64::new(1);
static ENGINE_REGISTRY: OnceLock<RwLock<HashMap<u64, EngineRegistryEntry>>> = OnceLock::new();

fn registry() -> &'static RwLock<HashMap<u64, EngineRegistryEntry>> {
    ENGINE_REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

#[derive(uniffi::Object)]
pub struct AudioEngine {
    id: u64,
    cache_dir: PathBuf,
    vad_runner: Arc<Option<SileroVadRunner>>,
    vad_status_message: String,
    state: Arc<RwLock<EngineProjectState>>,
    fx_params: Arc<AtomicFxParams>,
    meters: Arc<AtomicMeterState>,
    ctrl: Arc<PlaybackSharedControl>,
    prefetch: Arc<PrefetchController>,
    #[cfg(target_os = "android")]
    oboe_driver: OboeAudioDriver,
    export_progress_bp: AtomicU32,
    export_cancel: AtomicBool,
    export_lock: Mutex<()>,
}

#[uniffi::export]
impl AudioEngine {
    #[uniffi::constructor]
    pub fn new(cache_dir: String, vad_model_path: Option<String>) -> Arc<Self> {
        Self::new_internal(cache_dir, vad_model_path, true)
    }

    pub fn engine_id(&self) -> u64 {
        self.id
    }

    pub fn get_engine_info(&self) -> EngineInfo {
        let vad_engine = if self.vad_runner.is_some() {
            "Silero VAD v5 ONNX (tract-onnx)".to_string()
        } else {
            "Adaptive DSP Fallback".to_string()
        };
        let audio_backend = if cfg!(target_os = "android") {
            "Oboe / AAudio LowLatency".to_string()
        } else {
            "Host Offline Renderer".to_string()
        };
        EngineInfo {
            engine_api_version: ENGINE_API_VERSION.to_string(),
            rust_target_arch: current_rust_target_triple().to_string(),
            audio_backend,
            vad_engine,
            vad_status_message: self.vad_status_message.clone(),
            sample_format: "32-bit Float Internal".to_string(),
            hardware_sample_rate: self.ctrl.output_sample_rate.load(Ordering::Relaxed),
        }
    }

    pub fn import_audio_file(
        &self,
        input_path: String,
        display_name: String,
    ) -> Result<SourceSummary, EngineError> {
        let source_id = self.alloc_source_id();
        let src = decode_with_symphonia_to_mmap(
            Path::new(&input_path),
            &self.cache_dir,
            source_id,
            &display_name,
        )?;
        self.register_decoded_source(src)
    }

    pub fn import_raw_stereo_f32(
        &self,
        raw_f32_path: String,
        sample_rate: u32,
        original_channels: u16,
        display_name: String,
        used_platform_fallback: bool,
    ) -> Result<SourceSummary, EngineError> {
        let source_id = self.alloc_source_id();
        let src = MmapSource::from_raw_stereo_f32_file(
            PathBuf::from(raw_f32_path),
            source_id,
            display_name,
            sample_rate,
            original_channels,
            used_platform_fallback,
        )?;
        self.register_decoded_source(src)
    }

    /// Generates a real 12-second synthesized podcast session (speech-formant sentences, breaths,
    /// room tone, and low-level HVAC hum) into an mmap cache for instant studio exploration.
    pub fn generate_demo_speech_track(&self) -> Result<SourceSummary, EngineError> {
        let sr = 48_000_u32;
        let dur_sec = 12_usize;
        let total_frames = sr as usize * dur_sec;
        let mut stereo = vec![0.0_f32; total_frames * 2];

        // Speech islands (start_sec, end_sec) separated by natural & long pauses
        let speech_islands = [
            (0.45_f32, 2.35_f32),
            (3.60_f32, 5.55_f32),
            (6.95_f32, 9.10_f32),
            (10.25_f32, 11.45_f32),
        ];

        for i in 0..total_frames {
            let t = i as f32 / sr as f32;
            // Subtle room tone + 60Hz HVAC hum (-48 dBFS)
            let noise_seed = ((i.wrapping_mul(1664525).wrapping_add(1013904223)) >> 16) as f32 / 65535.0;
            let room = (noise_seed - 0.5) * 0.005 + (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.002;

            let mut voice = 0.0_f32;
            for &(s0, s1) in &speech_islands {
                if t >= s0 && t <= s1 {
                    let local = t - s0;
                    let fade_in = (local / 0.025).min(1.0);
                    let fade_out = ((s1 - t) / 0.035).min(1.0);
                    let syllable_env = 0.55 + 0.45 * (2.0 * std::f32::consts::PI * 4.2 * local).sin().abs();
                    let f0 = 135.0 + 25.0 * (2.0 * std::f32::consts::PI * 1.3 * local).sin();
                    let harm1 = (2.0 * std::f32::consts::PI * f0 * t).sin() * 0.24;
                    let harm2 = (2.0 * std::f32::consts::PI * f0 * 2.0 * t).sin() * 0.16;
                    let formant1 = (2.0 * std::f32::consts::PI * 620.0 * t).sin() * 0.12;
                    let formant2 = (2.0 * std::f32::consts::PI * 1480.0 * t).sin() * 0.06;
                    voice += (harm1 + harm2 + formant1 + formant2) * syllable_env * fade_in * fade_out;
                }
            }
            let sample = (room + voice).clamp(-0.98, 0.98);
            stereo[i * 2] = sample;
            stereo[i * 2 + 1] = sample;
        }

        let source_id = self.alloc_source_id();
        let src = MmapSource::create_from_stereo_samples(
            &self.cache_dir,
            source_id,
            "ZeroCross_Podcast_Demo.wav",
            sr,
            &stereo,
        )?;
        self.register_decoded_source(src)
    }

    pub fn play(&self) {
        self.ctrl.is_playing.store(true, Ordering::Release);
        self.prefetch.wake();
    }

    pub fn pause(&self) {
        self.ctrl.is_playing.store(false, Ordering::Release);
        self.meters.decay_to_silence();
    }

    pub fn toggle_play_pause(&self) -> bool {
        let was_playing = self.ctrl.is_playing.load(Ordering::Acquire);
        let next = !was_playing;
        self.ctrl.is_playing.store(next, Ordering::Release);
        if next {
            let cur = self.ctrl.playhead_sample.load(Ordering::Acquire);
            let total = self.ctrl.total_timeline_samples.load(Ordering::Acquire);
            if total > 0 && cur >= total {
                self.ctrl.trigger_seek(0);
            }
            self.prefetch.wake();
        } else {
            self.meters.decay_to_silence();
        }
        next
    }

    pub fn seek(&self, timeline_sample: u64) {
        let total = self.ctrl.total_timeline_samples.load(Ordering::Acquire);
        let clamped = timeline_sample.min(total);
        self.ctrl.trigger_seek(clamped);
        self.prefetch.wake();
    }

    pub fn set_duck_gain(&self, gain: f32) {
        self.ctrl
            .duck_gain_bits
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn notify_audio_route_changed(&self) {
        #[cfg(target_os = "android")]
        self.oboe_driver.request_restart();
    }

    pub fn get_clips(&self) -> Vec<ClipSegment> {
        let guard = self.state.read().unwrap();
        guard.edl_history.snapshot().clips.clone()
    }

    pub fn get_edl_info(&self) -> EdlSummary {
        let guard = self.state.read().unwrap();
        self.build_edl_summary(&guard)
    }

    pub fn razor_split_at(&self, timeline_sample: u64) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.razor_split(timeline_sample);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn trim_clip(
        &self,
        clip_id: u64,
        new_source_start: u64,
        new_source_end: u64,
        new_timeline_pos: u64,
    ) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard
            .edl_history
            .trim_clip(clip_id, new_source_start, new_source_end, new_timeline_pos);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn ripple_delete_clip(&self, clip_id: u64) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.ripple_delete_clip(clip_id);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn ripple_delete_range(&self, start_sample: u64, end_sample: u64) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.ripple_delete_range(start_sample, end_sample);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn duplicate_clip(&self, clip_id: u64) -> Option<u64> {
        let mut guard = self.state.write().unwrap();
        let id = guard.edl_history.duplicate_clip(clip_id);
        if id.is_some() {
            self.sync_scene_locked(&guard);
        }
        id
    }

    pub fn set_clip_gain(&self, clip_id: u64, gain_db: f32) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.set_clip_gain(clip_id, gain_db);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn set_clip_fades(
        &self,
        clip_id: u64,
        fade_in_samples: u64,
        fade_out_samples: u64,
        fade_curve: FadeCurve,
    ) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.set_clip_fades(
            clip_id,
            fade_in_samples,
            fade_out_samples,
            fade_curve,
        );
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn toggle_clip_mute(&self, clip_id: u64) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.toggle_clip_mute(clip_id);
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn undo(&self) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.undo().is_some();
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    pub fn redo(&self) -> bool {
        let mut guard = self.state.write().unwrap();
        let changed = guard.edl_history.redo().is_some();
        if changed {
            self.sync_scene_locked(&guard);
        }
        changed
    }

    /// Runs sub-2ms 1D segmentation over cached 10ms frames without re-decoding audio.
    pub fn resegment_autocut(&self, config: AutoCutConfig) -> AutoCutReport {
        let mut guard = self.state.write().unwrap();
        guard.autocut_config = config;
        let Some(src_id) = guard.active_source_id else {
            return AutoCutReport {
                regions: Vec::new(),
                original_duration_ms: 0,
                new_duration_ms: 0,
                time_saved_ms: 0,
                time_saved_percent: 0.0,
                active_cuts_count: 0,
                resegmentation_latency_us: 0,
                vad_model_active: self.vad_runner.is_some(),
                vad_status_message: self.vad_status_message.clone(),
            };
        };

        let feat = guard.features.get(&src_id).cloned();
        let src = guard.sources.get(&src_id).cloned();
        let Some(feat_cache) = feat else {
            return AutoCutReport {
                regions: Vec::new(),
                original_duration_ms: 0,
                new_duration_ms: 0,
                time_saved_ms: 0,
                time_saved_percent: 0.0,
                active_cuts_count: 0,
                resegmentation_latency_us: 0,
                vad_model_active: self.vad_runner.is_some(),
                vad_status_message: self.vad_status_message.clone(),
            };
        };

        let report = resegment(
            &feat_cache,
            src.as_deref(),
            &config,
            &guard.autocut_regions,
        );
        guard.autocut_regions = report.regions.clone();
        self.sync_scene_locked(&guard);
        report
    }

    pub fn apply_autocut_preset(&self, preset: AutoCutPreset) -> AutoCutReport {
        let cfg = AutoCutConfig::from_preset(preset);
        self.resegment_autocut(cfg)
    }

    pub fn toggle_cut_region_keep(&self, region_id: u64) -> AutoCutReport {
        let t0 = Instant::now();
        let mut guard = self.state.write().unwrap();
        for r in &mut guard.autocut_regions {
            if r.id == region_id {
                r.excluded_keep = !r.excluded_keep;
                break;
            }
        }
        let report = self.build_autocut_report_locked(&guard, t0.elapsed().as_micros() as u64);
        self.sync_scene_locked(&guard);
        report
    }

    pub fn update_cut_region_bounds(
        &self,
        region_id: u64,
        start_sample: u64,
        end_sample: u64,
        snap_zero_crossing: bool,
    ) -> AutoCutReport {
        let t0 = Instant::now();
        let mut guard = self.state.write().unwrap();
        let active_id = guard.active_source_id;
        let src = active_id.and_then(|id| guard.sources.get(&id)).cloned();
        let total = src.as_ref().map(|s| s.total_frames).unwrap_or(u64::MAX);
        let sr = src.as_ref().map(|s| s.sample_rate).unwrap_or(48_000);
        let radius = (2 * sr as u64) / 1000;

        let mut ns = start_sample.min(total);
        let mut ne = end_sample.min(total);
        if snap_zero_crossing {
            if let Some(s) = src.as_deref() {
                if ns > 0 {
                    ns = snap_to_zero_crossing(s, ns, radius);
                }
                if ne < total {
                    ne = snap_to_zero_crossing(s, ne, radius);
                }
            }
        }

        if ne > ns {
            for r in &mut guard.autocut_regions {
                if r.id == region_id {
                    r.start_sample = ns;
                    r.end_sample = ne;
                    r.manual_override = true;
                    break;
                }
            }
        }
        let report = self.build_autocut_report_locked(&guard, t0.elapsed().as_micros() as u64);
        self.sync_scene_locked(&guard);
        report
    }

    /// Toggles Live A/B Skip-Preview mid-playback without stopping audio.
    pub fn set_skip_preview_enabled(&self, enabled: bool) {
        self.ctrl.skip_preview_enabled.store(enabled, Ordering::Release);
        self.ctrl.bump_generation_at_current_playhead();
        self.prefetch.wake();
    }

    pub fn commit_autocut_ripple(&self, micro_crossfade_ms: u32) -> EdlSummary {
        let mut guard = self.state.write().unwrap();
        let sr = guard.edl_history.snapshot().sample_rate.max(8000) as u64;
        let xfade_samples = (micro_crossfade_ms.clamp(2, 20) as u64 * sr) / 1000;
        let cuts: Vec<(u64, u64)> = guard
            .autocut_regions
            .iter()
            .filter(|r| !r.excluded_keep && r.end_sample > r.start_sample)
            .map(|r| (r.start_sample, r.end_sample))
            .collect();
        if !cuts.is_empty() {
            guard.edl_history.apply_autocut_ripple(&cuts, xfade_samples);
            guard.autocut_regions.clear();
        }
        self.ctrl.skip_preview_enabled.store(false, Ordering::Release);
        self.sync_scene_locked(&guard);
        self.build_edl_summary(&guard)
    }

    pub fn commit_autocut_split_and_mute(&self, micro_crossfade_ms: u32) -> EdlSummary {
        let mut guard = self.state.write().unwrap();
        let sr = guard.edl_history.snapshot().sample_rate.max(8000) as u64;
        let xfade_samples = (micro_crossfade_ms.clamp(2, 20) as u64 * sr) / 1000;
        let cuts: Vec<(u64, u64)> = guard
            .autocut_regions
            .iter()
            .filter(|r| !r.excluded_keep && r.end_sample > r.start_sample)
            .map(|r| (r.start_sample, r.end_sample))
            .collect();
        if !cuts.is_empty() {
            guard
                .edl_history
                .apply_autocut_split_and_mute(&cuts, xfade_samples);
            guard.autocut_regions.clear();
        }
        self.ctrl.skip_preview_enabled.store(false, Ordering::Release);
        self.sync_scene_locked(&guard);
        self.build_edl_summary(&guard)
    }

    pub fn update_fx_config(&self, config: FxRackConfig) {
        self.fx_params.store_config(&config);
    }

    pub fn get_fx_config(&self) -> FxRackConfig {
        self.fx_params.load_config()
    }

    pub fn evaluate_eq_curve(&self, bands: Vec<EqBandConfig>, freqs_hz: Vec<f32>) -> Vec<f32> {
        let sr = self.ctrl.output_sample_rate.load(Ordering::Relaxed);
        evaluate_eq_curve_db(&bands, sr, &freqs_hz)
    }

    pub fn capture_noise_profile_range(&self, start_sample: u64, end_sample: u64) -> bool {
        let (edl, sources) = {
            let guard = self.state.read().unwrap();
            (guard.edl_history.snapshot(), guard.sources.clone())
        };
        let total = edl.total_timeline_samples();
        if total == 0 {
            return false;
        }
        let s = start_sample.min(total);
        let e = end_sample.min(total);
        if e <= s + 1024 {
            return false;
        }
        let count = (e - s).min(48_000 * 4) as usize;
        let mut buf = Vec::with_capacity(count * 2);
        for i in 0..count {
            let (l, r) = sample_edl_frame(&edl, &sources, s + i as u64);
            buf.push(l);
            buf.push(r);
        }
        let profile = capture_noise_profile_from_interleaved(&buf);
        self.fx_params.noise_profile.store_profile(&profile);
        true
    }

    pub fn clear_noise_profile(&self) {
        self.fx_params.noise_profile.clear();
    }

    pub fn measure_timeline_lufs(&self) -> LoudnessSummary {
        let (edl, sources) = {
            let guard = self.state.read().unwrap();
            (guard.edl_history.snapshot(), guard.sources.clone())
        };
        let total = edl.total_timeline_samples() as usize;
        if total == 0 {
            return LoudnessSummary {
                integrated_lufs: -70.0,
                true_peak_db: -96.0,
            };
        }
        let mut pcm = vec![0.0_f32; total * 2];
        pcm.par_chunks_mut(16384 * 2)
            .enumerate()
            .for_each(|(b, chunk)| {
                let base = (b * 16384) as u64;
                for f in 0..(chunk.len() / 2) {
                    let (l, r) = sample_edl_frame(&edl, &sources, base + f as u64);
                    chunk[f * 2] = l;
                    chunk[f * 2 + 1] = r;
                }
            });
        let (lufs, tp) = measure_integrated_lufs_and_true_peak(&pcm, edl.sample_rate);
        LoudnessSummary {
            integrated_lufs: lufs,
            true_peak_db: tp,
        }
    }

    pub fn export_timeline(&self, config: ExportConfig) -> Result<ExportResult, EngineError> {
        let _guard = self.export_lock.lock().unwrap();
        let (edl, sources) = {
            let st = self.state.read().unwrap();
            (st.edl_history.snapshot(), st.sources.clone())
        };
        run_offline_export(
            &edl,
            &sources,
            &self.fx_params,
            &config,
            &self.export_progress_bp,
            &self.export_cancel,
        )
    }

    pub fn get_export_progress(&self) -> f32 {
        self.export_progress_bp.load(Ordering::Relaxed) as f32 / 10_000.0
    }

    pub fn cancel_export(&self) {
        self.export_cancel.store(true, Ordering::Release);
    }
}

impl AudioEngine {
    pub fn new_internal(
        cache_dir: String,
        vad_model_path: Option<String>,
        start_audio_hardware: bool,
    ) -> Arc<Self> {
        init_platform_logging();
        let cache_path = PathBuf::from(&cache_dir);
        let _ = std::fs::create_dir_all(&cache_path);

        let (vad_opt, vad_status_message) =
            SileroVadRunner::try_load(vad_model_path.as_deref().map(Path::new));

        let initial_edl = EdlState {
            version: 1,
            sample_rate: 48_000,
            clips: Vec::new(),
        };

        let state = Arc::new(RwLock::new(EngineProjectState {
            next_source_id: 1,
            active_source_id: None,
            sources: HashMap::new(),
            mipmaps: HashMap::new(),
            features: HashMap::new(),
            edl_history: EdlHistory::new(initial_edl),
            autocut_config: AutoCutConfig::default(),
            autocut_regions: Vec::new(),
        }));

        let fx_params = AtomicFxParams::new();
        let meters = AtomicMeterState::new();
        let ctrl = PlaybackSharedControl::new(48_000);

        let (producer, _consumer) = RingBuffer::<AudioPacket>::new(RING_PACKET_CAPACITY);
        let prefetch = Arc::new(PrefetchController::start(producer, Arc::clone(&ctrl)));

        #[cfg(target_os = "android")]
        let oboe_driver = {
            let _ = start_audio_hardware;
            OboeAudioDriver::start(
                Arc::clone(&fx_params),
                Arc::clone(&meters),
                Arc::clone(&ctrl),
                Arc::clone(&prefetch),
            )
        };
        #[cfg(not(target_os = "android"))]
        let _ = start_audio_hardware;

        let id = NEXT_ENGINE_ID.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut reg) = registry().write() {
            reg.insert(
                id,
                EngineRegistryEntry {
                    state: Arc::clone(&state),
                    ctrl: Arc::clone(&ctrl),
                    meters: Arc::clone(&meters),
                },
            );
        }

        Arc::new(Self {
            id,
            cache_dir: cache_path,
            vad_runner: Arc::new(vad_opt),
            vad_status_message,
            state,
            fx_params,
            meters,
            ctrl,
            prefetch,
            #[cfg(target_os = "android")]
            oboe_driver,
            export_progress_bp: AtomicU32::new(0),
            export_cancel: AtomicBool::new(false),
            export_lock: Mutex::new(()),
        })
    }

    fn alloc_source_id(&self) -> u64 {
        let mut guard = self.state.write().unwrap();
        let id = guard.next_source_id;
        guard.next_source_id += 1;
        id
    }

    fn register_decoded_source(&self, src: Arc<MmapSource>) -> Result<SourceSummary, EngineError> {
        let vad_ref = self.vad_runner.as_ref().as_ref();
        let (mipmap_res, feat_res) = rayon::join(
            || MipmapPyramid::build_or_load(&src, &self.cache_dir),
            || SourceFeatureCache::build_or_load(&src, &self.cache_dir, vad_ref, &self.vad_status_message),
        );
        let mipmap = mipmap_res?;
        let features = feat_res?;

        let mut guard = self.state.write().unwrap();
        guard.active_source_id = Some(src.id);
        guard.sources.insert(src.id, Arc::clone(&src));
        guard.mipmaps.insert(src.id, mipmap);
        let vad_active = features.vad_active;
        let vad_msg = features.vad_status_message.clone();
        guard.features.insert(src.id, features);

        let initial = EdlState::new_single_source(src.id, src.sample_rate, src.total_frames);
        guard.edl_history = EdlHistory::new(initial);
        guard.autocut_regions.clear();
        self.ctrl.is_playing.store(false, Ordering::Release);
        self.ctrl.skip_preview_enabled.store(false, Ordering::Release);
        self.ctrl.trigger_seek(0);
        self.sync_scene_locked(&guard);

        Ok(SourceSummary {
            source_id: src.id,
            name: src.name.clone(),
            sample_rate: src.sample_rate,
            original_channels: src.original_channels,
            total_samples: src.total_frames,
            duration_ms: src.duration_ms(),
            used_platform_fallback: src.used_platform_fallback,
            vad_model_active: vad_active,
            vad_status_message: vad_msg,
        })
    }

    fn sync_scene_locked(&self, guard: &EngineProjectState) {
        let edl = guard.edl_history.snapshot();
        let total = edl.total_timeline_samples();
        self.ctrl.total_timeline_samples.store(total, Ordering::Release);
        let cur_play = self.ctrl.playhead_sample.load(Ordering::Acquire);
        if cur_play > total {
            self.ctrl.trigger_seek(total);
        } else {
            self.ctrl.bump_generation_at_current_playhead();
        }
        let xfade_samples = (guard.autocut_config.micro_crossfade_ms.clamp(2, 20) as u64
            * edl.sample_rate.max(8000) as u64)
            / 1000;
        let preview_map = Arc::new(AutoCutPreviewMap::from_regions(
            &guard.autocut_regions,
            xfade_samples,
        ));
        self.prefetch
            .update_scene(edl, guard.sources.clone(), preview_map);
    }

    fn build_edl_summary(&self, guard: &EngineProjectState) -> EdlSummary {
        let snap = guard.edl_history.snapshot();
        EdlSummary {
            version: snap.version,
            sample_rate: snap.sample_rate,
            total_samples: snap.total_timeline_samples(),
            can_undo: guard.edl_history.can_undo(),
            can_redo: guard.edl_history.can_redo(),
            clip_count: snap.clips.len() as u32,
        }
    }

    fn build_autocut_report_locked(
        &self,
        guard: &EngineProjectState,
        latency_us: u64,
    ) -> AutoCutReport {
        let Some(src_id) = guard.active_source_id else {
            return AutoCutReport {
                regions: Vec::new(),
                original_duration_ms: 0,
                new_duration_ms: 0,
                time_saved_ms: 0,
                time_saved_percent: 0.0,
                active_cuts_count: 0,
                resegmentation_latency_us: latency_us,
                vad_model_active: self.vad_runner.is_some(),
                vad_status_message: self.vad_status_message.clone(),
            };
        };
        let src = guard.sources.get(&src_id);
        let total_samples = src.map(|s| s.total_frames).unwrap_or(0);
        let sr = src.map(|s| s.sample_rate).unwrap_or(48_000);
        let feat = guard.features.get(&src_id);
        let vad_active = feat.map(|f| f.vad_active).unwrap_or(self.vad_runner.is_some());
        let vad_msg = feat
            .map(|f| f.vad_status_message.clone())
            .unwrap_or_else(|| self.vad_status_message.clone());

        build_report(
            guard.autocut_regions.clone(),
            total_samples,
            sr,
            latency_us,
            vad_active,
            vad_msg,
        )
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Ok(mut reg) = registry().write() {
            reg.remove(&self.id);
        }
    }
}

/// Zero-copy JNI endpoint writing `(min, max, rms)` f32 triples directly into a Kotlin DirectByteBuffer.
#[no_mangle]
pub unsafe extern "system" fn Java_com_sonance_audioeditor_nativebridge_FastAudioBridge_nativeFillWaveformViewport(
    env: JNIEnv,
    _cls: JClass,
    engine_id: jlong,
    start_sample: jlong,
    end_sample: jlong,
    pixel_width: jint,
    out_buffer: JByteBuffer,
) -> jint {
    if engine_id <= 0 || pixel_width <= 0 || end_sample <= start_sample {
        return 0;
    }
    let Ok(bytes) = env.get_direct_buffer_address(&out_buffer) else {
        return 0;
    };
    let Ok(cap) = env.get_direct_buffer_capacity(&out_buffer) else {
        return 0;
    };
    let max_cols = cap / 12;
    let cols = (pixel_width as usize).min(max_cols);
    if cols == 0 || (bytes as usize) % 4 != 0 {
        return 0;
    }
    let out_floats = std::slice::from_raw_parts_mut(bytes as *mut f32, cols * 3);

    let state_arc = {
        let Ok(reg) = registry().read() else {
            return 0;
        };
        let Some(entry) = reg.get(&(engine_id as u64)) else {
            return 0;
        };
        Arc::clone(&entry.state)
    };

    let Ok(guard) = state_arc.read() else {
        return 0;
    };
    let edl = guard.edl_history.snapshot();
    let written = query_edl_viewport(
        &edl,
        &guard.sources,
        &guard.mipmaps,
        start_sample.max(0) as u64,
        end_sample.max(0) as u64,
        cols,
        out_floats,
    );
    written as jint
}

/// Zero-copy JNI endpoint writing 64-byte lock-free playback & metering telemetry into a DirectByteBuffer.
#[no_mangle]
pub unsafe extern "system" fn Java_com_sonance_audioeditor_nativebridge_FastAudioBridge_nativeFillTelemetry(
    env: JNIEnv,
    _cls: JClass,
    engine_id: jlong,
    out_buffer: JByteBuffer,
) -> jboolean {
    if engine_id <= 0 {
        return JNI_FALSE;
    }
    let Ok(bytes) = env.get_direct_buffer_address(&out_buffer) else {
        return JNI_FALSE;
    };
    let Ok(cap) = env.get_direct_buffer_capacity(&out_buffer) else {
        return JNI_FALSE;
    };
    if cap < 64 {
        return JNI_FALSE;
    }
    let out = std::slice::from_raw_parts_mut(bytes, 64);

    let (ctrl, meters) = {
        let Ok(reg) = registry().read() else {
            return JNI_FALSE;
        };
        let Some(entry) = reg.get(&(engine_id as u64)) else {
            return JNI_FALSE;
        };
        (Arc::clone(&entry.ctrl), Arc::clone(&entry.meters))
    };

    let playhead = ctrl.playhead_sample.load(Ordering::Acquire) as i64;
    let total = ctrl.total_timeline_samples.load(Ordering::Acquire) as i64;
    let is_playing = if ctrl.is_playing.load(Ordering::Acquire) { 1.0_f32 } else { 0.0_f32 };
    let peak_l = f32::from_bits(meters.peak_left_db.load(Ordering::Relaxed));
    let peak_r = f32::from_bits(meters.peak_right_db.load(Ordering::Relaxed));
    let rms_l = f32::from_bits(meters.rms_left_db.load(Ordering::Relaxed));
    let rms_r = f32::from_bits(meters.rms_right_db.load(Ordering::Relaxed));
    let gr = f32::from_bits(meters.comp_gr_db.load(Ordering::Relaxed));
    let m_lufs = f32::from_bits(meters.momentary_lufs.load(Ordering::Relaxed));
    let i_lufs = f32::from_bits(meters.integrated_lufs.load(Ordering::Relaxed));
    let tp = f32::from_bits(meters.true_peak_db.load(Ordering::Relaxed));
    let xruns = meters.xrun_count.load(Ordering::Relaxed) as i32;
    let sr = ctrl.output_sample_rate.load(Ordering::Relaxed) as i32;
    let skip_prev = if ctrl.skip_preview_enabled.load(Ordering::Acquire) { 1i32 } else { 0i32 };

    out[0..8].copy_from_slice(&playhead.to_ne_bytes());
    out[8..16].copy_from_slice(&total.to_ne_bytes());
    out[16..20].copy_from_slice(&is_playing.to_ne_bytes());
    out[20..24].copy_from_slice(&peak_l.to_ne_bytes());
    out[24..28].copy_from_slice(&peak_r.to_ne_bytes());
    out[28..32].copy_from_slice(&rms_l.to_ne_bytes());
    out[32..36].copy_from_slice(&rms_r.to_ne_bytes());
    out[36..40].copy_from_slice(&gr.to_ne_bytes());
    out[40..44].copy_from_slice(&m_lufs.to_ne_bytes());
    out[44..48].copy_from_slice(&i_lufs.to_ne_bytes());
    out[48..52].copy_from_slice(&tp.to_ne_bytes());
    out[52..56].copy_from_slice(&xruns.to_ne_bytes());
    out[56..60].copy_from_slice(&sr.to_ne_bytes());
    out[60..64].copy_from_slice(&skip_prev.to_ne_bytes());

    JNI_TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autocut::segmenter::AutoCutMode;
    use crate::dsp::dynamics::{CompressorConfig, GateConfig, LimiterConfig};
    use crate::dsp::eq::default_eq_bands;
    use crate::dsp::lufs::{normalize_buffer_to_lufs, LufsTarget};
    use crate::dsp::rack::FxRackProcessor;
    use crate::engine::renderer::{RealtimeCallbackRenderer, PACKET_FRAMES};
    use crate::export::ExportFormat;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    // Thread-local allocation counter to prove ZERO heap allocations in the real-time audio callback!
    struct CountingAllocator;
    thread_local! {
        static COUNTING_ACTIVE: Cell<bool> = const { Cell::new(false) };
        static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    }
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            COUNTING_ACTIVE.with(|a| {
                if a.get() {
                    ALLOC_COUNT.with(|c| c.set(c.get() + 1));
                }
            });
            System.alloc(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            System.dealloc(ptr, layout)
        }
    }
    #[global_allocator]
    static GLOBAL: CountingAllocator = CountingAllocator;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sonance_test_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn synthesize_speech_silence_pink(sr: u32, secs: usize) -> Vec<f32> {
        let frames = sr as usize * secs;
        let mut out = vec![0.0_f32; frames * 2];
        // Pink-noise-like 3-pole filter state
        let mut b0 = 0.0_f32;
        let mut b1 = 0.0_f32;
        let mut b2 = 0.0_f32;
        let mut seed = 1234567_u32;

        // Speech bursts: [0.5..2.0], [3.5..5.0], [6.5..8.0]
        let bursts = [(0.5_f32, 2.0_f32), (3.5_f32, 5.0_f32), (6.5_f32, 8.0_f32)];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let white = ((seed >> 16) as f32 / 32768.0) - 1.0;
            b0 = 0.997 * b0 + white * 0.029;
            b1 = 0.985 * b1 + white * 0.032;
            b2 = 0.950 * b2 + white * 0.048;
            let pink_floor = (b0 + b1 + b2) * 0.015; // ~ -45 dBFS room noise

            let mut sig = pink_floor;
            for &(s0, s1) in &bursts {
                if t >= s0 && t <= s1 {
                    let local = t - s0;
                    let env = (local / 0.02).min(1.0) * ((s1 - t) / 0.02).min(1.0);
                    let f1 = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.28;
                    let f2 = (2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.16;
                    sig += (f1 + f2) * env;
                }
            }
            let s = sig.clamp(-0.98, 0.98);
            out[i * 2] = s;
            out[i * 2 + 1] = s;
        }
        out
    }

    // ==================== AUTO-GATE 2 TESTS ====================

    #[test]
    fn gate2_edl_ripple_delete_and_undo_redo_invariants() {
        let sr = 48_000_u32;
        let total = sr as u64 * 10; // 10 seconds
        let mut hist = EdlHistory::new(EdlState::new_single_source(1, sr, total));

        assert!(!hist.can_undo());
        assert!(!hist.can_redo());

        // Razor split at 2.0s and 6.0s -> 3 clips
        assert!(hist.razor_split(sr as u64 * 2));
        assert!(hist.razor_split(sr as u64 * 6));
        assert_eq!(hist.snapshot().clips.len(), 3);
        assert_eq!(hist.snapshot().total_timeline_samples(), total);

        // Ripple delete middle clip (4 seconds long)
        let mid_id = hist.snapshot().clips[1].id;
        assert!(hist.ripple_delete_clip(mid_id));
        let snap = hist.snapshot();
        assert_eq!(snap.clips.len(), 2);
        assert_eq!(snap.total_timeline_samples(), sr as u64 * 6);
        assert_eq!(snap.clips[1].timeline_pos_sample, sr as u64 * 2);

        // Undo restores 3 clips and 10s duration
        assert!(hist.undo().is_some());
        assert_eq!(hist.snapshot().clips.len(), 3);
        assert_eq!(hist.snapshot().total_timeline_samples(), total);

        // Redo reapplies ripple delete
        assert!(hist.redo().is_some());
        assert_eq!(hist.snapshot().clips.len(), 2);
        assert_eq!(hist.snapshot().total_timeline_samples(), sr as u64 * 6);

        // Batch Auto-Cut ripple (500 cuts simulation!)
        let mut big_hist = EdlHistory::new(EdlState::new_single_source(1, sr, sr as u64 * 1000));
        let cuts: Vec<(u64, u64)> = (0..500)
            .map(|k| {
                let s = (k as u64 * 2) * sr as u64 + 24_000;
                (s, s + 24_000)
            })
            .collect();
        assert!(big_hist.apply_autocut_ripple(&cuts, 384));
        assert_eq!(big_hist.snapshot().clips.len(), 501);
        assert_eq!(
            big_hist.snapshot().total_timeline_samples(),
            sr as u64 * 1000 - 500 * 24_000
        );
        assert!(big_hist.undo().is_some());
        assert_eq!(big_hist.snapshot().total_timeline_samples(), sr as u64 * 1000);
    }

    #[test]
    fn gate2_mipmap_accuracy_and_throughput() {
        let dir = temp_dir("mipmap");
        let sr = 48_000_u32;
        // 30 seconds stereo (1.44M frames)
        let pcm = synthesize_speech_silence_pink(sr, 30);
        let src = MmapSource::create_from_stereo_samples(&dir, 1, "bench.wav", sr, &pcm).unwrap();

        let t0 = Instant::now();
        let pyr = MipmapPyramid::build_or_load(&src, &dir).unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[BENCHMARK] Mipmap pyramid (5 levels) for 30s @ 48kHz built in {:.2} ms ({:.1}x realtime)",
            elapsed_ms,
            30_000.0 / elapsed_ms.max(0.01)
        );

        assert_eq!(pyr.levels[0].block_size, 64);
        assert_eq!(pyr.levels[1].block_size, 256);
        assert_eq!(pyr.levels[2].block_size, 1024);
        assert_eq!(pyr.levels[3].block_size, 4096);
        assert_eq!(pyr.levels[4].block_size, 16384);

        // Verify bucket 0 min/max/rms matches raw frames 0..64 exactly
        let mut raw_min = f32::INFINITY;
        let mut raw_max = f32::NEG_INFINITY;
        let mut raw_sq = 0.0_f64;
        for f in 0..64 {
            let m = src.read_mono(f);
            raw_min = raw_min.min(m);
            raw_max = raw_max.max(m);
            raw_sq += (m as f64) * (m as f64);
        }
        let raw_rms = (raw_sq / 64.0).sqrt() as f32;
        let b0 = pyr.levels[0].buckets[0];
        assert!((b0.min - raw_min).abs() < 1e-6);
        assert!((b0.max - raw_max).abs() < 1e-6);
        assert!((b0.rms - raw_rms).abs() < 1e-6);

        // Verify disk reload parity
        let cache_file = dir.join("source_1.mipmap.bin");
        let reloaded = MipmapPyramid::load_from_file(&cache_file, 1, sr, src.total_frames).unwrap();
        assert_eq!(reloaded.levels[4].buckets.len(), pyr.levels[4].buckets.len());

        // Verify viewport query
        let edl = EdlState::new_single_source(1, sr, src.total_frames);
        let mut sources = HashMap::new();
        sources.insert(1, Arc::clone(&src));
        let mut mipmaps = HashMap::new();
        mipmaps.insert(1, Arc::clone(&pyr));
        let mut out = vec![0.0_f32; 1024 * 3];
        let cols = query_edl_viewport(&edl, &sources, &mipmaps, 0, src.total_frames, 1024, &mut out);
        assert_eq!(cols, 1024);
        assert!(out.iter().any(|&v| v.abs() > 0.1));
    }

    #[test]
    fn gate2_realtime_audio_callback_zero_heap_allocations() {
        let sr = 48_000_u32;
        let (mut prod, cons) = RingBuffer::<AudioPacket>::new(RING_PACKET_CAPACITY);
        let fx_params = AtomicFxParams::new();
        let mut fx_cfg = fx_params.load_config();
        fx_cfg.eq_enabled = true;
        fx_cfg.gate.enabled = true;
        fx_cfg.compressor.enabled = true;
        fx_cfg.limiter.enabled = true;
        fx_cfg.nr_enabled = true;
        fx_params.store_config(&fx_cfg);

        let meters = AtomicMeterState::new();
        let ctrl = PlaybackSharedControl::new(sr);
        ctrl.is_playing.store(true, Ordering::Release);

        // Push 20 test packets (2560 frames) so STFT overlap-add (1024-sample latency) is primed
        for p in 0..20 {
            let mut pkt = AudioPacket {
                generation: 1,
                playhead_sample: (p * PACKET_FRAMES) as u64,
                frames_valid: PACKET_FRAMES as u16,
                end_of_stream: false,
                samples: [0.0; PACKET_FRAMES * 2],
            };
            for i in 0..PACKET_FRAMES {
                let frame_idx = p * PACKET_FRAMES + i;
                let v = ((frame_idx as f32) * 0.08).sin() * 0.45;
                pkt.samples[i * 2] = v;
                pkt.samples[i * 2 + 1] = v;
            }
            prod.push(pkt).unwrap();
        }

        let mut rt = RealtimeCallbackRenderer::new(cons, sr, fx_params, meters, ctrl);
        let mut out_buf = [0.0_f32; 512 * 2];

        // Warmup 2 blocks (1024 frames) to prime STFT overlap-add buffer
        rt.render_callback_frames(&mut out_buf);
        rt.render_callback_frames(&mut out_buf);

        // Assert strictly ZERO heap allocations during real-time callback rendering
        ALLOC_COUNT.with(|c| c.set(0));
        COUNTING_ACTIVE.with(|a| a.set(true));
        rt.render_callback_frames(&mut out_buf);
        COUNTING_ACTIVE.with(|a| a.set(false));

        let allocs = ALLOC_COUNT.with(|c| c.get());
        assert_eq!(
            allocs, 0,
            "Real-time audio callback performed {} heap allocations!",
            allocs
        );
        assert!(
            out_buf.iter().any(|&s| s.abs() > 0.01),
            "Expected non-silent FX output after STFT latency"
        );
    }

    // ==================== AUTO-GATE 3 TESTS ====================

    #[test]
    fn gate3_autocut_dsp_and_silero_vad_and_zero_crossing_and_sub5ms_latency() {
        let dir = temp_dir("autocut");
        let sr = 48_000_u32;
        let pcm = synthesize_speech_silence_pink(sr, 9); // 9s: bursts [0.5..2.0], [3.5..5.0], [6.5..8.0]
        let src = MmapSource::create_from_stereo_samples(&dir, 1, "speech_test.wav", sr, &pcm).unwrap();

        let vad_asset = "/Users/aashishkumarray/Desktop/creativity-with-ai/audio-editor/app/src/main/assets/models/silero_vad.onnx";
        let (vad_opt, vad_msg) = SileroVadRunner::try_load(Some(Path::new(vad_asset)));
        assert!(vad_opt.is_some(), "Silero VAD failed to load: {}", vad_msg);

        // Also verify graceful fallback when model path is missing (never fails silently!)
        let (missing_vad, missing_msg) = SileroVadRunner::try_load(Some(Path::new("/nonexistent/vad.onnx")));
        assert!(missing_vad.is_none());
        assert!(missing_msg.contains("falling back"));

        let feat_cache = SourceFeatureCache::build_or_load(
            &src,
            &dir,
            vad_opt.as_ref(),
            &vad_msg,
        )
        .unwrap();
        assert!(feat_cache.vad_active);

        // Test Mode A (Adaptive DSP) Hard Cut
        let cfg_dsp = AutoCutConfig {
            mode: AutoCutMode::AdaptiveDsp,
            auto_adaptive_threshold: true,
            threshold_db: -38.0,
            min_silence_ms: 400,
            pre_roll_ms: 45,
            post_roll_ms: 80,
            pause_compression: false,
            target_pause_ms: 0,
            micro_crossfade_ms: 8,
            zero_crossing_snap: true,
        };
        let report_dsp = resegment(&feat_cache, Some(&src), &cfg_dsp, &[]);
        println!(
            "[BENCHMARK] Auto-Cut DSP resegmentation: {} us ({} cuts, saved {}ms / {:.1}%)",
            report_dsp.resegmentation_latency_us,
            report_dsp.active_cuts_count,
            report_dsp.time_saved_ms,
            report_dsp.time_saved_percent
        );
        assert!(
            report_dsp.active_cuts_count >= 3,
            "Expected >= 3 silence cuts (leading, 2 inter-burst, trailing), got {}",
            report_dsp.active_cuts_count
        );
        assert!(
            report_dsp.resegmentation_latency_us < 5000,
            "Re-segmentation latency {} us exceeded 5000 us!",
            report_dsp.resegmentation_latency_us
        );

        // Test Mode B (AI Speech-Aware VAD + DSP Fusion) with Pause Compression
        let cfg_vad = AutoCutConfig {
            mode: AutoCutMode::AiSpeechVad,
            pause_compression: true,
            target_pause_ms: 250,
            ..cfg_dsp
        };
        let report_vad = resegment(&feat_cache, Some(&src), &cfg_vad, &[]);
        println!(
            "[BENCHMARK] Auto-Cut AI VAD+DSP resegmentation: {} us ({} cuts, saved {}ms)",
            report_vad.resegmentation_latency_us,
            report_vad.active_cuts_count,
            report_vad.time_saved_ms
        );
        assert!(report_vad.resegmentation_latency_us < 5000);
        assert!(report_vad.active_cuts_count >= 3);

        // Apply Ripple Cut with 8ms equal-power micro-crossfades and assert click-free splice boundaries
        let mut edl_hist = EdlHistory::new(EdlState::new_single_source(1, sr, src.total_frames));
        let cuts: Vec<(u64, u64)> = report_dsp
            .regions
            .iter()
            .map(|r| (r.start_sample, r.end_sample))
            .collect();
        let xfade_samples = (8 * sr as u64) / 1000;
        assert!(edl_hist.apply_autocut_ripple(&cuts, xfade_samples));

        let edl = edl_hist.snapshot();
        let mut sources = HashMap::new();
        sources.insert(1, Arc::clone(&src));

        // Verify adjacent sample delta around every splice boundary is smooth/click-free
        for clip in &edl.clips[1..] {
            let boundary = clip.timeline_pos_sample;
            let (l_prev, _) = sample_edl_frame(&edl, &sources, boundary.saturating_sub(1));
            let (l_curr, _) = sample_edl_frame(&edl, &sources, boundary);
            let delta = (l_curr - l_prev).abs();
            assert!(
                delta < 0.08,
                "Click detected at splice sample {}: delta = {}",
                boundary,
                delta
            );
        }

        // Benchmark 10-minute (60,000 frames @ 10ms) slider recalculation speed
        let mut huge_frames = Vec::with_capacity(60_000);
        for k in 0..60_000 {
            huge_frames.push(crate::autocut::features::AnalysisFrame {
                rms_db: if (k / 100) % 2 == 0 { -18.0 } else { -54.0 },
                zcr: 0.08,
                spectral_flatness: 0.15,
                vad_speech_prob: if (k / 100) % 2 == 0 { 0.92 } else { 0.02 },
            });
        }
        let huge_cache = SourceFeatureCache {
            source_id: 99,
            sample_rate: sr,
            total_source_frames: 60_000 * 480,
            hop_samples: 480,
            window_samples: 960,
            frames: huge_frames,
            vad_active: true,
            vad_status_message: "ok".into(),
        };
        let huge_rep = resegment(&huge_cache, None, &cfg_vad, &[]);
        println!(
            "[BENCHMARK] 10-min (60,000 frames) Auto-Cut slider recalc: {} us ({} cuts)",
            huge_rep.resegmentation_latency_us, huge_rep.active_cuts_count
        );
        assert!(huge_rep.resegmentation_latency_us < 5000);
    }

    // ==================== AUTO-GATE 4 TESTS ====================

    #[test]
    fn gate4_dsp_stability_no_nan_inf_and_lufs_accuracy() {
        let sr = 48_000_u32;
        let mut fx = FxRackProcessor::new(sr);
        let params = AtomicFxParams::new();
        let mut cfg = FxRackConfig {
            eq_enabled: true,
            eq_bands: default_eq_bands().to_vec(),
            gate: GateConfig { enabled: true, ..Default::default() },
            compressor: CompressorConfig { enabled: true, threshold_db: -20.0, ratio: 4.0, makeup_db: 6.0, ..Default::default() },
            limiter: LimiterConfig { enabled: true, ceiling_db: -1.0, lookahead_ms: 3.0 },
            nr_enabled: true,
            nr_attenuation_db: 12.0,
            nr_has_profile: false,
        };
        cfg.eq_bands[0].gain_db = 8.0;
        cfg.eq_bands[2].gain_db = 6.0;
        params.store_config(&cfg);

        // Extreme stress signal: impulse + clipping +4.0 + NaN + Inf
        let mut buf = vec![0.0_f32; 4096 * 2];
        buf[0] = 4.0;
        buf[1] = -4.0;
        buf[100] = f32::NAN;
        buf[101] = f32::INFINITY;
        buf[102] = f32::NEG_INFINITY;
        for i in 200..4096 {
            let s = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 2.5;
            buf[i * 2] = s;
            buf[i * 2 + 1] = s;
        }

        let meters = AtomicMeterState::new();
        fx.process_inplace(&mut buf, &params, Some(&meters));
        for (idx, &s) in buf.iter().enumerate() {
            assert!(s.is_finite(), "Non-finite output at sample {}: {}", idx, s);
            assert!(
                s.abs() <= 0.90,
                "Brickwall -1.0 dBTP limiter ceiling breached at {}: {}",
                idx,
                s
            );
        }

        // EBU R128 LUFS target accuracy test (-14, -16, -23 LUFS within ±0.3 LU)
        let tone_frames = sr as usize * 3;
        let mut base_tone = vec![0.0_f32; tone_frames * 2];
        for i in 0..tone_frames {
            let s = (2.0 * std::f32::consts::PI * 997.0 * i as f32 / sr as f32).sin() * 0.25;
            base_tone[i * 2] = s;
            base_tone[i * 2 + 1] = s;
        }

        for target in [-14.0_f32, -16.0_f32, -23.0_f32] {
            let mut work = base_tone.clone();
            let (lufs, tp) = normalize_buffer_to_lufs(&mut work, sr, target, -1.0);
            println!(
                "[LUFS TEST] Target {:.1} LUFS -> Measured {:.2} LUFS (TP {:.2} dBTP)",
                target, lufs, tp
            );
            assert!(
                (lufs - target).abs() <= 0.3,
                "LUFS target {} missed: got {}",
                target,
                lufs
            );
            assert!(tp <= -0.95, "True peak ceiling -1.0 dBTP exceeded: {}", tp);
        }
    }

    #[test]
    fn gate4_parallel_offline_export_wav_and_flac_roundtrip() {
        let dir = temp_dir("export");
        let sr = 48_000_u32;
        let pcm = synthesize_speech_silence_pink(sr, 5); // 5 seconds stereo
        let src = MmapSource::create_from_stereo_samples(&dir, 1, "exp_src.wav", sr, &pcm).unwrap();
        let edl = EdlState::new_single_source(1, sr, src.total_frames);
        let mut sources = HashMap::new();
        sources.insert(1, Arc::clone(&src));

        let fx_params = AtomicFxParams::new();
        let mut fx_cfg = fx_params.load_config();
        fx_cfg.eq_enabled = true;
        fx_cfg.compressor.enabled = true;
        fx_cfg.limiter.enabled = true;
        fx_params.store_config(&fx_cfg);

        let prog = AtomicU32::new(0);
        let cancel = AtomicBool::new(false);

        // 1. WAV 24-bit @ 44.1kHz (testing Rubato sinc resampling + LUFS -16)
        let wav_path = dir.join("out_24bit_44k.wav");
        let wav_res = run_offline_export(
            &edl,
            &sources,
            &fx_params,
            &ExportConfig {
                format: ExportFormat::Wav24,
                target_sample_rate: 44_100,
                lufs_target: LufsTarget::Minus16,
                true_peak_ceiling_db: -1.0,
                apply_fx_rack: true,
                output_path: wav_path.to_string_lossy().to_string(),
            },
            &prog,
            &cancel,
        )
        .unwrap();
        println!(
            "[BENCHMARK] Offline WAV 24-bit 44.1kHz + FX + LUFS: {:.1}x realtime ({}ms), LUFS={:.2}",
            wav_res.realtime_speedup, wav_res.render_time_ms, wav_res.measured_lufs
        );
        assert!(wav_res.realtime_speedup > 1.0);
        assert!((wav_res.measured_lufs - (-16.0)).abs() <= 0.3);
        let reader = hound::WavReader::open(&wav_path).unwrap();
        assert_eq!(reader.spec().sample_rate, 44_100);
        assert_eq!(reader.spec().bits_per_sample, 24);
        assert!(reader.len() > 400_000);

        // 2. FLAC 16-bit @ 48kHz + Symphonia roundtrip decode verify
        let flac_path = dir.join("out_16bit_48k.flac");
        let flac_res = run_offline_export(
            &edl,
            &sources,
            &fx_params,
            &ExportConfig {
                format: ExportFormat::Flac16,
                target_sample_rate: 48_000,
                lufs_target: LufsTarget::Minus14,
                true_peak_ceiling_db: -1.0,
                apply_fx_rack: true,
                output_path: flac_path.to_string_lossy().to_string(),
            },
            &prog,
            &cancel,
        )
        .unwrap();
        println!(
            "[BENCHMARK] Offline FLAC 16-bit 48kHz + FX + LUFS: {:.1}x realtime ({}ms), LUFS={:.2}",
            flac_res.realtime_speedup, flac_res.render_time_ms, flac_res.measured_lufs
        );
        assert!((flac_res.measured_lufs - (-14.0)).abs() <= 0.3);

        // Verify Symphonia decodes the exported FLAC cleanly back into an MmapSource
        let decoded_back = decode_with_symphonia_to_mmap(&flac_path, &dir, 2, "roundtrip.flac").unwrap();
        assert_eq!(decoded_back.sample_rate, 48_000);
        assert_eq!(decoded_back.total_frames, src.total_frames);
    }

    #[test]
    fn gate4_audio_engine_end_to_end_pipeline() {
        let dir = temp_dir("engine_e2e");
        let vad_asset = "/Users/aashishkumarray/Desktop/creativity-with-ai/audio-editor/app/src/main/assets/models/silero_vad.onnx";
        let eng = AudioEngine::new_internal(
            dir.to_string_lossy().to_string(),
            Some(vad_asset.to_string()),
            false,
        );

        let src_sum = eng.generate_demo_speech_track().unwrap();
        assert_eq!(src_sum.sample_rate, 48_000);
        assert_eq!(src_sum.duration_ms, 12_000);
        assert!(src_sum.vad_model_active);

        let info = eng.get_engine_info();
        assert_eq!(info.engine_api_version, "1.0.0");
        assert_eq!(engine_api_version(), "1.0.0");
        assert_eq!(engine_version(), "zerocross-audio-core/1.0.0");
        assert_eq!(info.sample_format, "32-bit Float Internal");
        assert!(info.vad_engine.contains("Silero VAD"));

        let report = eng.resegment_autocut(AutoCutConfig::default());
        assert!(report.active_cuts_count >= 3);
        assert!(report.resegmentation_latency_us < 5000);

        // Toggle A/B Skip-Preview mid-session
        eng.set_skip_preview_enabled(true);
        eng.set_skip_preview_enabled(false);

        // Toggle first cut region keep -> cut count decreases by 1
        let first_id = report.regions[0].id;
        let toggled = eng.toggle_cut_region_keep(first_id);
        assert_eq!(toggled.active_cuts_count + 1, report.active_cuts_count);

        // Commit ripple cut & verify Undo restores original 12s timeline
        let edl_after = eng.commit_autocut_ripple(8);
        assert!(edl_after.can_undo);
        assert!(edl_after.total_samples < src_sum.total_samples);
        assert!(eng.undo());
        assert_eq!(eng.get_edl_info().total_samples, src_sum.total_samples);

        // Capture STFT noise profile from opening pause and measure LUFS
        assert!(eng.capture_noise_profile_range(0, 16_000));
        let lufs = eng.measure_timeline_lufs();
        assert!(lufs.integrated_lufs > -60.0 && lufs.integrated_lufs < 0.0);

        // Export WAV 16-bit
        let out_wav = dir.join("e2e_master.wav");
        let res = eng
            .export_timeline(ExportConfig {
                format: ExportFormat::Wav16,
                target_sample_rate: 48_000,
                lufs_target: LufsTarget::Minus16,
                true_peak_ceiling_db: -1.0,
                apply_fx_rack: true,
                output_path: out_wav.to_string_lossy().to_string(),
            })
            .unwrap();
        assert!(res.rendered_frames > 0);
        assert!((res.measured_lufs - (-16.0)).abs() <= 0.3);
    }
}
