# Sonance Studio — Android Audio Editor Architecture

## 1. System Overview

Sonance Studio is a low-latency, non-destructive Android audio editor built on a dual-layer architecture:
- **Native Engine (`rust-audio-core`)**: Written in Rust, compiled via `cargo-ndk` into `arm64-v8a` and `x86_64` shared libraries (`libaudio_core.so`), executing all audio decoding, memory-mapped caching, multi-resolution mipmap generation, DSP effects, Silero VAD inference, Edit Decision List (EDL) evaluation, Oboe real-time playback, and multi-core offline rendering.
- **Android UI & Platform Layer (`app`)**: Written in Kotlin + Jetpack Compose (Material 3 OLED Studio theme), connected to Rust via Mozilla UniFFI for structured control APIs and zero-copy `DirectByteBuffer` JNI endpoints for 60/120fps waveform rendering and audio metering.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                    Kotlin / Jetpack Compose UI Layer                    │
│  MainTimelineScreen │ AutoCutStudioScreen │ FxRackSheet │ ExportSheet   │
│  (120fps Zero-Alloc WaveformCanvas + DirectByteBuffer Metering Loop)    │
└───────────────┬─────────────────────────────────────────┬───────────────┘
                │ UniFFI (EDL, AutoCut, FX, Transport)    │ JNI DirectByteBuffer
                ▼                                         ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                  rust-audio-core (libaudio_core.so)                     │
│  ┌──────────────────────┐   ┌────────────────────────────────────────┐  │
│  │  Symphonia Decoder   │──▶│ memmap2 32-bit Float Stereo PCM Cache  │  │
│  │  + MediaCodec Bridge │   └──────┬──────────────────┬──────────────┘  │
│  └──────────────────────┘          │                  │                 │
│                                    ▼                  ▼                 │
│  ┌──────────────────────┐   ┌──────────────┐   ┌─────────────────────┐  │
│  │  Rayon Mipmap Builder│   │ 10ms Feature │   │ Prefetch Thread     │  │
│  │  (64..16384 sppx)    │   │ Extractor +  │   │ (EDL + Crossfade +  │  │
│  └──────────────────────┘   │ Silero VAD   │   │  Rubato Resampler)  │  │
│                             └──────┬───────┘   └──────────┬──────────┘  │
│                                    │                      │ rtrb SPSC   │
│                                    ▼                      ▼             │
│  ┌──────────────────────┐   ┌──────────────┐   ┌─────────────────────┐  │
│  │ Sub-2ms 1D Segmenter │──▶│ Immutable    │   │ Oboe LowLatency     │  │
│  │ (DSP + VAD Fusion)   │   │ Versioned EDL│   │ Audio Callback      │  │
│  └──────────────────────┘   └──────────────┘   │ + Zero-Alloc FX Rack│  │
│                                                └─────────────────────┘  │
└─────────────────────────────────────────────────────────────────────────┘
```

## 2. Core Engineering Decisions & Assumptions

1. **Canonical Internal Audio Format**:
   - Imported audio is decoded asynchronously into a temporary `memmap2`-backed file containing interleaved stereo `f32` PCM frames at the source's native sample rate. Mono sources are duplicated symmetrically into L/R stereo so all timeline segments, crossfades, and FX stages operate uniformly without branch divergence.
   - Multi-rate playback and export are handled by `rubato` sinc resampling: in the non-real-time prefetch thread when `source_sample_rate != hardware_sample_rate`, and in the offline exporter when `target_sample_rate != source_sample_rate`.
2. **Real-Time Audio Thread Contract**:
   - Inside Oboe's `on_audio_ready` callback: **zero heap allocations**, **zero locks/mutexes**, **zero file I/O**, and **zero JNI calls**.
   - The background prefetch thread owns `Arc<EdlSnapshot>`, `Arc<MmapAudioCache>`, `AutoCutPreviewOverlay`, and optional `rubato` resampler, pushing fixed-size `Copy` `AudioPacket` structs tagged with `seek_generation: u64` into an `rtrb` SPSC ring buffer.
   - When the user scrubs, seeks, or toggles A/B Skip-Preview mid-playback, `seek_generation` increments atomically (`Release`), causing the Oboe callback to drop stale packets in $O(1)$ without locking, while the prefetch thread restarts from the new timeline position.
   - The 32-bit FX Rack (`FxRackProcessor`) runs directly inside the audio callback using pre-allocated delay lines and pre-allocated `rustfft` scratch buffers, reading `AtomicU32` bit-packed float parameters (`Relaxed`) for sub-buffer-latency parameter updates.
3. **Oboe Device Routing & Recovery**:
   - Uses `oboe::PerformanceMode::LowLatency` and `SharingMode::Shared` (automatic AAudio on API 27+, OpenSL ES fallback on legacy hardware).
   - Implements `on_error_after_close` to detect route changes / disconnects (Bluetooth headphones, USB DAC, 3.5mm jack unplug) and automatically triggers an asynchronous stream rebuild on a supervisor thread, restoring playback cleanly at the exact atomic playhead sample.
4. **Non-Destructive Versioned EDL**:
   - Source files are never mutated. Timeline state is an immutable `EdlState` containing ordered `ClipSegment` nodes (`id`, `source_id`, `source_start_sample`, `source_end_sample`, `timeline_pos_sample`, `gain_db`, `fade_in_samples`, `fade_out_samples`, `fade_curve`, `muted`, `crossfade_in_samples`).
   - Edits (Razor, Trim, Ripple Delete, Duplicate, Per-Clip Gain/Fade, Auto-Cut batch commit of 500+ segments) produce a new snapshot pushed onto an infinite Undo/Redo stack.
5. **Decoupled Auto-Cutter Architecture (Sub-2ms Recalculation)**:
   - **Stage 1 (One-time per source)**: `rayon` computes 10ms-hop `AnalysisFrame` vectors (`rms_db`, `zcr`, `spectral_flatness`, `vad_speech_prob`) over 20ms Hann windows and persists them to disk (`<cache_dir>/<source_id>.features.bin`). Silero VAD ONNX (`silero_vad.onnx`, 16kHz resampled via `rubato`) runs via `tract-onnx` (pure Rust, zero C++ ABI issues across Android SoCs). If ONNX asset loading fails, the engine logs an explicit warning and falls back gracefully to Mode A (Adaptive DSP).
   - **Stage 2 (Interactive slider updates)**: `segmenter::resegment()` operates exclusively on `&[AnalysisFrame]`, evaluating local 10th-percentile adaptive noise floor + hysteresis + Mode A/B fusion + Pre/Post-roll + Pause Compression, then snaps every cut edge to a zero crossing within $\pm 2\text{ ms}$ on the mmap cache.
   - **Stage 3 (Live A/B Skip-Preview)**: Skip-Preview wraps the active cut list into a transient playback exclusion map evaluated by the prefetch thread, allowing instantaneous mid-playback A/B toggling without mutating the EDL until committed.
6. **Zero-Copy Viewport & Telemetry JNI Bridge**:
   - Kotlin pre-allocates reusable `ByteBuffer.allocateDirect` buffers (`allocateWaveformBuffer` at 12 bytes/col `[min, max, rms]`, and `allocateTelemetryBuffer` at 64 bytes) for waveform mipmap slices and 60/120Hz metering telemetry (`playhead_sample`, `total_samples`, `is_playing`, `peak_L/R`, `rms_L/R`, `comp_gr_db`, `momentary_lufs`, `integrated_lufs`, `true_peak_db`, `xrun_count`, `sample_rate`, `skip_preview_active`).
   - Rust writes directly into `GetDirectBufferAddress` via `FastAudioBridge`, ensuring zero per-frame allocations in Jetpack Compose `DrawScope`.
7. **Platform Fallback & Export**:
   - **Decoding**: `symphonia` handles WAV, FLAC, MP3, AAC, OGG/Vorbis, ALAC. Unsupported container formats (e.g., proprietary M4A/HE-AAC/Opus-WebM) fall back seamlessly to Android `MediaExtractor` + `MediaCodec` streaming 32-bit float/16-bit PCM directly into the Rust mmap builder.
   - **Export**: Multi-threaded `rayon` pipeline renders EDL slices + micro-crossfades + active FX rack + optional two-pass EBU R128 integrated LUFS normalization (`-14 / -16 / -23 LUFS`, `-1.0 dBTP` true-peak ceiling) + `rubato` sample-rate conversion (`44.1 / 48 / 96 kHz`), writing WAV (16/24/32f) via `hound`, FLAC via `flacenc`, or streaming PCM to Android `MediaCodec` + `MediaMuxer` for AAC/M4A output inside a Foreground Service.
