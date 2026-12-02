<div align="center">
  <img src="assets/brand/banner.svg" alt="ZeroCross Banner" width="100%"/>

  <br/><br/>

  [![Release](https://img.shields.io/badge/Release-v1.0.0-00E5FF?style=for-the-badge&logo=github)](https://github.com/RayAashish/zerocross/releases/tag/v1.0.0)
  [![Android API](https://img.shields.io/badge/Android-API%2026%2B%20%7C%20Target%2035-3DDC84?style=for-the-badge&logo=android&logoColor=white)](app/build.gradle.kts)
  [![Engine API](https://img.shields.io/badge/Engine%20API-v1.0.0-FFB300?style=for-the-badge)](docs/API_REFERENCE.md)
  [![Rust Core](https://img.shields.io/badge/Rust-Audio%20DSP%20Core-DEA584?style=for-the-badge&logo=rust&logoColor=white)](rust-audio-core/Cargo.toml)
  [![Kotlin Compose](https://img.shields.io/badge/Kotlin-Jetpack%20Compose%20M3-7F52FF?style=for-the-badge&logo=kotlin&logoColor=white)](app/src/main/java/com/sonance/audioeditor/MainActivity.kt)
  [![License](https://img.shields.io/badge/License-MIT-EBF0F7?style=for-the-badge)](LICENSE)
</div>

---

## Direct Android APK Download (`v1.0.0`)

> **Recommended for modern Android phones (`arm64-v8a`):**
>
> [![Download ZeroCross APK](https://img.shields.io/badge/Download%20APK-ZeroCross%20v1.0.0%20(arm64--v8a)-00E5FF?style=for-the-badge&logo=android&logoColor=0A0B0E)](https://github.com/RayAashish/zerocross/releases/download/v1.0.0/ZeroCross-v1.0.0-arm64-v8a.apk)
> &nbsp;
> [![Download Universal APK](https://img.shields.io/badge/Download%20Universal%20APK-arm64%20%2B%20x86__64-FFB300?style=for-the-badge&logo=android&logoColor=0A0B0E)](https://github.com/RayAashish/zerocross/releases/download/v1.0.0/ZeroCross-v1.0.0-universal.apk)

### Android Install Instructions
1. Download **`ZeroCross-v1.0.0-arm64-v8a.apk`** (or **`ZeroCross-v1.0.0-universal.apk`** for `x86_64` emulators / all ABIs) from [GitHub Releases](https://github.com/RayAashish/zerocross/releases/tag/v1.0.0).
2. On Android 8.0+ (API 26+), open the downloaded `.apk` and allow **Install unknown apps** for your browser or file manager if prompted.
3. Launch **ZeroCross** — import any audio file via Android Storage Access Framework (SAF) or tap **Load Demo Podcast** to test Silero VAD + Oboe LowLatency playback immediately.

---

## Core Capabilities

### 1. Flagship Explicit Auto-Cutter Studio
- **Dual Detection Modes**:
  - **Mode A — Adaptive DSP**: 20ms Hann-windowed short-time RMS + $O(N)$ sliding 10th-percentile local noise-floor tracking + ZCR / Spectral Flatness (Wiener entropy) gating.
  - **Mode B — AI Speech-Aware (Silero VAD v5 + DSP Fusion)**: Runs quantized Silero VAD ONNX (`assets/models/silero_vad.onnx`) natively in Rust via `tract-onnx` with `rubato` 16 kHz sinc resampling, fusing speech probability with tonal transient preservation while ignoring room tone, HVAC hum, and mic bumps (with explicit logged fallback to Adaptive DSP if model loading fails).
- **Decoupled Feature Extraction vs. Segmentation**: Per-10ms features (`rms_db`, `zcr`, `spectral_flatness`, `vad_speech_prob`) are computed once and cached to disk. Dragging any slider re-runs only the 1D segmentation pass in **sub-2ms** without re-decoding audio.
- **Surgical Controls & Natural Speech Preservation**:
  - Auto-Adaptive or Manual Threshold (`-60 dB` to `-10 dB`), Min Silence (`100 ms – 5000 ms`), independent Pre-Roll (`0–300 ms`, default `45 ms`) & Post-Roll (`0–300 ms`, default `80 ms`).
  - **Hard Cut vs. Pause Compression** (retains a natural gap such as `250 ms` instead of abrupt jump-cuts).
  - Mandatory **±2 ms Zero-Crossing Snap** + **Equal-Power Micro-Crossfades** (`2–20 ms`, default `8 ms`).
  - **One-Tap Presets**: *Tight Podcast*, *Natural VO*, *Fast Reels/YT*, *Music Trim*.
  - **Interactive Review UX**: Translucent hatched cut overlays, **Live A/B Skip-Preview** switchable mid-playback without stopping audio, tap-to-toggle Keep/Cut overrides, draggable region boundary handles, and live telemetry (`Original | New | Saved mm:ss & % | Cuts`).

### 2. Non-Destructive EDL Timeline & 120fps Waveform Canvas
- **Memory-Mapped 32-bit Float PCM Cache**: `symphonia` (`WAV`, `FLAC`, `MP3`, `AAC`, `OGG`, `ALAC`) + Android `MediaExtractor`/`MediaCodec` fallback decode directly into a `memmap2` interleaved stereo `f32` file for $O(1)$ seeking on multi-hour recordings.
- **5-Level Mipmap Pyramid**: Built in parallel via `rayon` at block sizes `64, 256, 1024, 4096, 16384` samples/pixel and cached to disk.
- **Zero-Allocation Compose Canvas**: Pre-allocated `DirectByteBuffer` (`FastAudioBridge`) streams viewport slices and 60Hz metering without per-frame JNI or GC allocations.
- **Immutable Versioned EDL**: Pinch-to-zoom, inertial scrub, Razor split, Trim handles, Ripple Delete, Duplicate, Mute, Per-Clip Gain, Linear/Log/S-Curve Fade In & Out, and infinite Undo/Redo snapshots.

### 3. Real-Time Lock-Free 32-Bit Float FX Rack
- **5-Band Parametric EQ**: RBJ biquad filters (`LowShelf`, `3× Peaking`, `HighShelf`) with real-time interactive frequency curve.
- **Dynamics Suite**: Noise Gate with hysteresis, Stereo Compressor with live gain-reduction meter, and 4x Catmull-Rom Lookahead True-Peak Brickwall Limiter.
- **Spectral Noise Reduction**: Zero-allocation 1024-pt STFT overlap-add processor with lock-free noise profile capture.
- **ITU-R BS.1770-4 / EBU R128 Loudness**: Live momentary/integrated LUFS & true-peak metering plus two-pass normalization (`-14 / -16 / -23 LUFS`, `-1.0 dBTP` ceiling).

### 4. Multi-Core Parallel Offline Export
- Multi-threaded `rayon` EDL render + active FX rack + `rubato` sinc sample-rate conversion (`44.1 / 48 / 96 kHz`) + optional LUFS normalization.
- Exports **WAV (16/24/32f)** via `hound`, **FLAC (16/24)** via `flacenc`, and **AAC/M4A** via `MediaCodec` + `MediaMuxer` inside an Android Foreground Service with live progress & cancel notification.

---

## System Architecture

```mermaid
flowchart LR
    UI["Jetpack Compose OLED UI\n(120fps WaveformCanvas + Controls)"]
    VM["AudioEditorViewModel\n(StateFlow + SAF + MediaCodec Bridge)"]
    UNIFFI["Mozilla UniFFI v0.29.5\n(ENGINE_API_VERSION 1.0.0)"]
    JNI["FastAudioBridge JNI\n(Zero-Copy DirectByteBuffer)"]

    EDL["Immutable Versioned EDL\n(Infinite Undo/Redo)"]
    MMAP["memmap2 32-bit Float Cache\n(symphonia + MediaCodec)"]
    MIP["Rayon Mipmap Pyramid\n(64..16384 sppx)"]
    AC["Explicit Auto-Cutter\n(10ms Features + Silero VAD)"]
    PRE["Disk-Prefetch Thread\n(EDL + Rubato + Skip-Preview)"]
    RING["rtrb Lock-Free Ring Buffer\n(Generation-Tagged Packets)"]
    RT["Google Oboe / AAudio LowLatency\n(Zero-Alloc Callback + FX Rack)"]

    UI --> VM
    VM --> UNIFFI
    UI --> JNI
    UNIFFI --> EDL
    UNIFFI --> MMAP
    UNIFFI --> AC
    JNI --> MIP
    JNI --> RT
    MMAP --> MIP
    MMAP --> AC
    MMAP --> PRE
    EDL --> PRE
    AC --> PRE
    PRE --> RING
    RING --> RT
```

Deep dives: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) · [docs/API_REFERENCE.md](docs/API_REFERENCE.md) · [CHANGELOG.md](CHANGELOG.md)

---

## Measured Benchmarks

All native benchmarks measured directly via `cargo test --release -- --nocapture` (`rust-audio-core`):

| Operation | Measured Result |
|---|---|
| Auto-Cut Adaptive DSP re-segmentation (9s clip, 5 cuts) | **33 µs** (`0.033 ms`) |
| Auto-Cut AI Silero VAD + DSP re-segmentation (9s clip, 4 cuts) | **27 µs** (`0.027 ms`) |
| Auto-Cut 10-minute timeline slider recalculation (60,000 frames, 300 cuts) | **1292 µs** (`1.29 ms`) |
| 5-level Mipmap Pyramid build (30s @ 48 kHz stereo) | **2.71 ms** (**11,083.6x** realtime) |
| Offline Parallel WAV 24-bit @ 44.1 kHz (FX + Rubato + `-16.00 LUFS`) | **58 ms** (**86.2x** realtime) |
| Offline Parallel FLAC 16-bit @ 48 kHz (FX + `-14.00 LUFS`) | **31 ms** (**161.3x** realtime) |
| Real-Time Audio Callback (`render_callback_frames`, all 5 FX active) | **0 heap allocations** (verified by `CountingAllocator`) |

> **Release APK Artifacts (`v1.0.0`, Signed APK Signature Scheme v2, `minSdk 26`, `targetSdk 35`)**:
> - `ZeroCross-v1.0.0-arm64-v8a.apk` — **18.7 MiB** (`19,564,308 bytes`)
> - `ZeroCross-v1.0.0-universal.apk` (`arm64-v8a` + `x86_64`) — **39.0 MiB** (`40,847,963 bytes`)

---

## Build From Source

### Prerequisites
- **Rust**: `rustc` / `cargo` (`1.80+`, tested on `1.99.1`) with targets `aarch64-linux-android` and `x86_64-linux-android`
- **`cargo-ndk`**: `cargo install cargo-ndk` (`4.1.2+`)
- **Android SDK & NDK**: Platform `android-35`, NDK `27.0.12077973`, CMake `3.22.1`
- **JDK**: OpenJDK `21` (`JAVA_HOME` pointing to JDK 21)

### Commands

```bash
# 1. Run native Rust unit, DSP, VAD, LUFS, and benchmark suite
cd rust-audio-core
cargo test --release -- --nocapture

# 2. Build Android native shared libraries (arm64-v8a & x86_64)
export ANDROID_HOME="$HOME/Library/Android/sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.0.12077973"
export PATH="$HOME/.cargo/bin:$ANDROID_HOME/cmake/3.22.1/bin:$PATH"
cargo ndk -t arm64-v8a -t x86_64 --platform 26 -o ../app/src/main/jniLibs build --release -p audio-core

# 3. Build Debug APK & run JVM unit tests
cd ..
./gradlew assembleDebug testDebugUnitTest

# 4. Build signed Release APKs (requires keystore.properties or ZEROCROSS_* env vars)
./gradlew assembleRelease
```
