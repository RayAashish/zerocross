# Changelog

All notable changes to **ZeroCross** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-02

### Added
- **ZeroCross Studio Branding**: Custom vector emblem (`assets/brand/logo.svg`), hero banner (`assets/brand/banner.svg`), Android Adaptive Icons (including Android 13+ monochrome themed icon and `mdpi`–`xxxhdpi` PNG fallbacks), branded splash overlay, and runtime **About & Engine Info** modal.
- **Rust Audio & DSP Core (`ENGINE_API_VERSION = "1.0.0"`)**:
  - `symphonia` async decoding into `memmap2` 32-bit float stereo PCM cache with Android `MediaExtractor`/`MediaCodec` fallback.
  - Parallel 5-level waveform mipmap pyramid (`64`, `256`, `1024`, `4096`, `16384`) via `rayon` with binary disk cache.
  - Lock-free `rtrb` SPSC prefetch thread + zero-allocation Oboe `LowLatency` audio callback with `on_error_after_close` Bluetooth/headphone route recovery.
  - Immutable versioned EDL (`ClipSegment`, Razor, Trim, Ripple Delete, Duplicate, Gain, Linear/Log/S-Curve Fades, infinite Undo/Redo).
- **Flagship Explicit Auto-Cutter Studio**:
  - Cached 10ms hop feature extraction (`rms_db`, `zcr`, `spectral_flatness`, Silero VAD v5 ONNX via `tract-onnx` with explicit fallback to Adaptive DSP).
  - Sub-2ms 1D re-segmentation over cached features with sliding 10th-percentile adaptive threshold, Pre/Post-Roll padding, Pause Compression, ±2ms zero-crossing snap, equal-power micro-crossfades, one-tap presets, per-region Keep/Cut overrides, and live A/B Skip-Preview mid-playback.
- **Real-Time 32-Bit FX Rack & Parallel Export**:
  - 5-band RBJ Parametric EQ with interactive curve, Noise Gate, Stereo Compressor with live GR meter, 4x Catmull-Rom Lookahead True-Peak Limiter, STFT Spectral Noise Reduction with captured noise profile, and ITU-R BS.1770-4 / EBU R128 LUFS meter & normalizer (`-14 / -16 / -23 LUFS`, `-1.0 dBTP`).
  - Parallel multi-core export (`WAV 16/24/32f`, `FLAC 16/24`, `AAC/M4A` via `MediaCodec` + `MediaMuxer`) with `rubato` sinc resampling (`44.1 / 48 / 96 kHz`) inside a Foreground Service.
- **Target Platforms & ABIs**:
  - Android `minSdk 26`, `targetSdk 35`, `compileSdk 35`.
  - Native release libraries built for `arm64-v8a` and `x86_64`.
