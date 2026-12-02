# ZeroCross — Technical Architecture Deep Dive

> **Engine API Version:** `1.0.0` (`zerocross-audio-core/1.0.0`)  
> **Internal Audio Format:** Canonical Interleaved Stereo 32-bit Float PCM (`f32`)  
> **Supported Android APIs:** `minSdk 26` (Android 8.0 Oreo) · `targetSdk 35` · `compileSdk 35`

---

## 1. Real-Time Audio Thread Lock-Free Contract

Inside Oboe's `on_audio_ready` callback (`RealtimeCallbackRenderer::render_callback_frames` in `crates/audio-core/src/engine/renderer.rs`), the following invariants are strictly enforced and verified by unit tests with a custom thread-local global allocation counter (`CountingAllocator`):

1. **Zero Heap Allocations**: No `Vec::push`, `Box`, `String`, `format!`, or `Vec::resize` occurs inside `render_callback_frames` or `FxRackProcessor::process_inplace`. All DSP scratch buffers (`SpectralNoiseReducer` FFT buffers/windows, `LookaheadLimiter` circular delay lines, `LiveLufsMeter` 320-bin histogram) are allocated once during engine initialization.
2. **Zero Locks or Syscalls**: No `Mutex`, `RwLock`, file I/O, or JNI calls run on the audio thread.
3. **SPSC `rtrb` Ring Buffer + Generation Tagging**:
   - A dedicated background disk-prefetch thread (`sonance-prefetch`, `crates/audio-core/src/engine/prefetch.rs`) reads the immutable `EdlState`, `MmapSource` map, and `AutoCutPreviewMap`, evaluates fades/crossfades/resampling, and pushes fixed-size `Copy` `AudioPacket` structs (`128` stereo frames each, `RING_PACKET_CAPACITY = 256`) into an `rtrb::Producer<AudioPacket>`.
   - Seeking, scrubbing, EDL edits, or mid-playback A/B Skip-Preview toggles increment `PlaybackSharedControl::seek_generation` atomically (`Ordering::AcqRel`).
   - `on_audio_ready` inspects `seek_generation` (`Ordering::Acquire`) and discards stale packets in $O(1)$ without blocking, while `sonance-prefetch` immediately restarts rendering from `seek_target_sample`.
4. **Lock-Free Parameter & Metering Atomics**:
   - All FX Rack parameters (5-band EQ, Noise Gate, Compressor, Lookahead Limiter, Spectral NR attenuation) are stored in `AtomicFxParams` as bit-packed `AtomicU32` / `AtomicBool` values (`Ordering::Relaxed`).
   - Real-time metering (`peak_left_db`, `peak_right_db`, `rms_left_db`, `rms_right_db`, `comp_gr_db`, `momentary_lufs`, `integrated_lufs`, `true_peak_db`, `xrun_count`) is published via `AtomicMeterState` and polled at ~60Hz over a zero-copy `DirectByteBuffer`.
5. **Hardware Route Recovery**:
   - `OboeAudioDriver` (`crates/audio-core/src/engine/oboe_output.rs`) opens `oboe::PerformanceMode::LowLatency` + `SharingMode::Shared` (AAudio on API 27+, OpenSL ES fallback).
   - `on_error_after_close` (wired headphones unplugged, Bluetooth route switch, USB DAC disconnect) signals a supervisor thread (`sonance-oboe-supervisor`) via an atomic flag + `Thread::unpark` (zero allocations/locks in callback), rebuilding the stream seamlessly at the current atomic `playhead_sample`.

---

## 2. Memory-Mapped 32-Bit Float PCM Cache (`cache.rs`)

- **Decode Pipeline**: `symphonia` (`WAV`, `FLAC`, `MP3`, `AAC`, `OGG/Vorbis`, `ALAC`) decodes source audio asynchronously into a temporary file `<cache_dir>/source_<id>.f32` containing canonical interleaved stereo `f32` frames at the source's native sample rate. Mono inputs are duplicated symmetrically; multi-channel inputs are downmixed cleanly.
- **Zero-Copy Random Access**: `MmapSource` maps the `.f32` cache read-only via `memmap2::Mmap`, providing $O(1)$ sample access during waveform zoom, scrubbing, zero-crossing snapping, prefetch rendering, and multi-threaded export—even on multi-hour files.
- **Platform Fallback**: When `symphonia` encounters an unsupported container or proprietary codec profile, it returns `EngineError::NeedsPlatformFallback`. Kotlin invokes `MediaCodecDecoderBridge` (`MediaExtractor` + `MediaCodec` requesting `ENCODING_PCM_FLOAT` with `ENCODING_PCM_16BIT` fallback) to write canonical `.f32` PCM and registers it via `AudioEngine::import_raw_stereo_f32`.

---

## 3. Multi-Resolution Waveform Mipmap Pyramid (`mipmap.rs`)

- **5 Pyramid Levels**: Built bottom-up in parallel via `rayon`:
  - Level 0: `64` samples/bucket (computed via `par_chunks(128)` over interleaved stereo `f32` mmap).
  - Levels 1–4: `256`, `1024`, `4096`, `16384` samples/bucket (each level reduces 4 child buckets via `min`, `max`, and exact RMS $\sqrt{\frac{1}{4}\sum r_i^2}$).
- **Disk Persistence**: Persisted with magic header `SNMP0001` to `<cache_dir>/source_<id>.mipmap.bin` for instant reload.
- **Zero-Alloc Viewport Rendering**: `query_edl_viewport` maps `[start_sample, end_sample)` across `pixel_width` columns against the active `EdlState` via `partition_point` binary search, scales by clip gain/fade envelopes, and writes `[min, max, rms]` float triples directly into Kotlin's pre-allocated `DirectByteBuffer` (`FastAudioBridge.nativeFillWaveformViewport`). Below 64 samples/pixel, it falls back seamlessly to raw `MmapSource` samples.

---

## 4. Non-Destructive Edit Decision List (EDL) (`edl.rs`)

- Source files are **never** mutated on disk.
- Timeline state is an immutable `EdlState { version, sample_rate, clips: Vec<ClipSegment> }` wrapped in `Arc<EdlState>` and managed by `EdlHistory` with unbounded `undo_stack` and `redo_stack`.
- Each `ClipSegment` stores `id`, `source_id`, `source_start_sample`, `source_end_sample`, `timeline_pos_sample`, `gain_db`, `fade_in_samples`, `fade_out_samples`, `fade_curve` (`Linear | Logarithmic | SCurve`), `muted`, and `crossfade_in_samples` (equal-power $\cos / \sin$ splice overlap).
- Batch transforms (`apply_autocut_ripple`, `apply_autocut_split_and_mute`) process 500+ cuts in a single $O(N + M)$ pass and push one atomic undo snapshot.

---

## 5. 3-Stage Explicit Auto-Cutter Pipeline (`autocut/`)

1. **Stage 1 — Cached 10ms Feature Extraction (`features.rs`, `vad.rs`)**:
   - Runs once per imported source in parallel (`rayon::join`) and persists to `<cache_dir>/source_<id>.features.bin` (`SNFT0001`).
   - **DSP Track**: 20ms Hann window at 10ms hops computing short-time `rms_db`, `zcr` (zero-crossing rate), and `spectral_flatness` (Wiener entropy via `rustfft`).
   - **Neural VAD Track**: Resamples audio to `16 kHz` via `rubato::SincFixedIn` and executes Silero VAD v5 (`silero_vad.onnx`, `[1, 576]` context+chunk + `[2, 1, 128]` recurrent LSTM state) natively in pure Rust via `tract-onnx`. If ONNX loading fails or is missing, the failure is logged explicitly and the engine falls back transparently to Adaptive DSP.
2. **Stage 2 — Sub-2ms 1D Segmentation (`segmenter.rs`)**:
   - Dragging any Auto-Cutter control re-runs **only** `resegment()` over the cached 1D `AnalysisFrame` slice—never re-decoding audio.
   - **Adaptive Threshold**: $O(N)$ sliding 101-bin (`1 dB` resolution) histogram over $\pm 4\text{ s}$ computes the local 10th-percentile noise floor.
   - **Dual Modes**:
     - *Mode A (Adaptive DSP)*: Energy + spectral flatness/ZCR noise gating.
     - *Mode B (AI Speech-Aware)*: Fuses `vad_speech_prob` with high-SNR tonal transient preservation while rejecting HVAC hum, room tone, and mic bumps.
   - **Natural Speech Preservation**: Applies morphological micro-dip closing, configurable `min_silence_ms` (`100–5000 ms`), `pre_roll_ms` (`0–300 ms`, default `45 ms`), `post_roll_ms` (`0–300 ms`, default `80 ms`), and optional **Pause Compression** (retaining a `target_pause_ms` natural gap instead of hard jump-cuts).
   - **Click-Free Boundaries**: Mandatory $\pm 2\text{ ms}$ zero-crossing snap (`snap_to_zero_crossing`) on every cut boundary plus equal-power micro-crossfades (`2–20 ms`, default `8 ms`).
3. **Stage 3 — Live A/B Skip-Preview**:
   - Builds a transient `AutoCutPreviewMap` evaluated in real time by the prefetch thread (`check_skip` + equal-power crossfade tail), enabling instant mid-playback A/B toggling without mutating the EDL.

---

## 6. 32-Bit Float DSP FX Rack & Parallel Export (`dsp/`, `export.rs`)

- **Spectral Noise Reduction (`noise_reduction.rs`)**: 1024-pt STFT (`256`-sample hop, 75% overlap `sqrt(Hann)` COLA) with lock-free `[AtomicU32; 513]` captured noise profile and temporal gain smoothing to eliminate musical noise.
- **Noise Gate & Feed-Forward Stereo Compressor (`dynamics.rs`)**: Exponential attack/release envelope followers, 2 dB gate hysteresis, stereo-linked compressor peak detector publishing real-time gain-reduction (`comp_gr_db`).
- **5-Band Parametric EQ (`eq.rs`)**: Direct Form II Transposed RBJ biquads (`LowShelf`, `3× Peaking`, `HighShelf`) with denormal flushing and coefficient recalculation only when atomic parameters change.
- **True-Peak Brickwall Lookahead Limiter (`dynamics.rs`)**: 4x Catmull-Rom cubic inter-sample true-peak estimator with pre-allocated 512-frame lookahead circular delay line.
- **ITU-R BS.1770-4 / EBU R128 Loudness (`lufs.rs`)**: Double-precision bilinear K-weighting filters (`Stage 1` +4 dB high-shelf + `Stage 2` 38 Hz RLB high-pass), 400ms overlapping blocks at 100ms hop, `-70 LUFS` absolute gate + `-10 LU` relative gate, supporting `-14 / -16 / -23 LUFS` target normalization with `-1.0 dBTP` brickwall ceiling.
- **Parallel Export (`export.rs`)**: `rayon` parallel EDL chunk render -> FX Rack -> `rubato` cubic sinc sample-rate conversion (`44.1 / 48 / 96 kHz`) -> optional EBU R128 normalization -> `hound` (WAV 16/24/32f), `flacenc` (FLAC 16/24 with RFC 9639 fixed-blocksize STREAMINFO normalization), or raw `f32` staging to Android `MediaCodecEncoderBridge` (`AAC-LC` + `MediaMuxer` `.m4a`) inside `ExportForegroundService`.
