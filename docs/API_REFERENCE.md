# ZeroCross Native Engine API Reference (`ENGINE_API_VERSION = "1.0.0"`)

All native APIs are generated via Mozilla UniFFI (`0.29.5`) under Kotlin package `uniffi.audio_core`, supplemented by zero-copy `DirectByteBuffer` JNI endpoints in `com.sonance.audioeditor.nativebridge.FastAudioBridge`.

---

## 1. Top-Level Functions & Constants

| Symbol | Rust Signature | Kotlin Signature | Description |
|---|---|---|---|
| `ENGINE_API_VERSION` | `pub const ENGINE_API_VERSION: &str = "1.0.0"` | — | Semantic native FFI contract version |
| `engine_api_version` | `fn engine_api_version() -> String` | `fun engineApiVersion(): String` | Returns `"1.0.0"` |
| `engine_version` | `fn engine_version() -> String` | `fun engineVersion(): String` | Returns `"zerocross-audio-core/1.0.0"` |

---

## 2. Exported Records & Enums

### `EngineInfo`
```kotlin
data class EngineInfo(
    val engineApiVersion: String,   // "1.0.0"
    val rustTargetArch: String,     // e.g. "aarch64-linux-android"
    val audioBackend: String,       // "Oboe / AAudio LowLatency"
    val vadEngine: String,          // "Silero VAD v5 ONNX (tract-onnx)" | "Adaptive DSP Fallback"
    val vadStatusMessage: String,   // Diagnostic load/fallback message
    val sampleFormat: String,       // "32-bit Float Internal"
    val hardwareSampleRate: UInt    // Active Oboe hardware stream rate in Hz
)
```

### `SourceSummary`
- `sourceId: ULong`, `name: String`, `sampleRate: UInt`, `originalChannels: UShort`, `totalSamples: ULong`, `durationMs: ULong`, `usedPlatformFallback: Boolean`, `vadModelActive: Boolean`, `vadStatusMessage: String`.

### `EdlSummary` & `ClipSegment`
- `EdlSummary`: `version: ULong`, `sampleRate: UInt`, `totalSamples: ULong`, `canUndo: Boolean`, `canRedo: Boolean`, `clipCount: UInt`.
- `ClipSegment`: `id: ULong`, `sourceId: ULong`, `sourceStartSample: ULong`, `sourceEndSample: ULong`, `timelinePosSample: ULong`, `gainDb: Float`, `fadeInSamples: ULong`, `fadeOutSamples: ULong`, `fadeCurve: FadeCurve` (`LINEAR | LOGARITHMIC | S_CURVE`), `muted: Boolean`, `crossfadeInSamples: ULong`.

### Auto-Cutter Types
- `AutoCutMode`: `ADAPTIVE_DSP`, `AI_SPEECH_VAD`
- `AutoCutPreset`: `TIGHT_PODCAST`, `NATURAL_VOICEOVER`, `FAST_REELS`, `MUSIC_SAMPLE_TRIM`, `CUSTOM`
- `AutoCutConfig`: `mode`, `autoAdaptiveThreshold`, `thresholdDb` (`-60f..-10f`), `minSilenceMs` (`100u..5000u`), `preRollMs` (`0u..300u`), `postRollMs` (`0u..300u`), `pauseCompression`, `targetPauseMs`, `microCrossfadeMs` (`2u..20u`), `zeroCrossingSnap`.
- `CutRegion`: `id: ULong`, `startSample: ULong`, `endSample: ULong`, `excludedKeep: Boolean`, `manualOverride: Boolean`, `avgRmsDb: Float`, `avgVadProb: Float`.
- `AutoCutReport`: `regions: List<CutRegion>`, `originalDurationMs`, `newDurationMs`, `timeSavedMs`, `timeSavedPercent`, `activeCutsCount`, `resegmentationLatencyUs`, `vadModelActive`, `vadStatusMessage`.

### FX Rack & Export Types
- `EqBandKind`: `LOW_SHELF`, `PEAKING`, `HIGH_SHELF`
- `EqBandConfig`: `kind: EqBandKind`, `freqHz: Float`, `gainDb: Float`, `q: Float`
- `GateConfig`: `enabled`, `thresholdDb`, `attackMs`, `releaseMs`
- `CompressorConfig`: `enabled`, `thresholdDb`, `ratio`, `attackMs`, `releaseMs`, `makeupDb`
- `LimiterConfig`: `enabled`, `ceilingDb`, `lookaheadMs`
- `FxRackConfig`: `eqEnabled`, `eqBands: List<EqBandConfig>`, `gate`, `compressor`, `limiter`, `nrEnabled`, `nrAttenuationDb`, `nrHasProfile`
- `LufsTarget`: `NONE`, `MINUS14`, `MINUS16`, `MINUS23`
- `LoudnessSummary`: `integratedLufs: Float`, `truePeakDb: Float`
- `ExportFormat`: `WAV16`, `WAV24`, `WAV32_FLOAT`, `FLAC16`, `FLAC24`, `AAC_M4A_RAW_F32`
- `ExportConfig`: `format`, `targetSampleRate`, `lufsTarget`, `truePeakCeilingDb`, `applyFxRack`, `outputPath`
- `ExportResult`: `outputPath`, `renderedFrames`, `sampleRate`, `renderTimeMs`, `realtimeSpeedup`, `measuredLufs`, `measuredTruePeakDb`

### `EngineError` (`EngineException` in Kotlin)
- `Io(msg)`, `Decode(msg)`, `NeedsPlatformFallback(msg)`, `InvalidArgument(msg)`, `Export(msg)`.

---

## 3. `AudioEngine` Object Methods

- **Lifecycle & Metadata**:
  - `AudioEngine(cacheDir: String, vadModelPath: String?)`
  - `engineId(): ULong`
  - `getEngineInfo(): EngineInfo`
- **Import**:
  - `importAudioFile(inputPath: String, displayName: String): SourceSummary` *(throws `NeedsPlatformFallback` if MediaCodec bridge is needed)*
  - `importRawStereoF32(rawF32Path: String, sampleRate: UInt, originalChannels: UShort, displayName: String, usedPlatformFallback: Boolean): SourceSummary`
  - `generateDemoSpeechTrack(): SourceSummary`
- **Transport & Audio Route**:
  - `play()`, `pause()`, `togglePlayPause(): Boolean`, `seek(timelineSample: ULong)`
  - `setDuckGain(gain: Float)`, `notifyAudioRouteChanged()`
- **Non-Destructive EDL Timeline**:
  - `getClips(): List<ClipSegment>`, `getEdlInfo(): EdlSummary`
  - `razorSplitAt(timelineSample: ULong): Boolean`
  - `trimClip(clipId, newSourceStart, newSourceEnd, newTimelinePos): Boolean`
  - `rippleDeleteClip(clipId): Boolean`, `rippleDeleteRange(startSample, endSample): Boolean`
  - `duplicateClip(clipId): ULong?`, `setClipGain(clipId, gainDb): Boolean`
  - `setClipFades(clipId, fadeInSamples, fadeOutSamples, fadeCurve): Boolean`, `toggleClipMute(clipId): Boolean`
  - `undo(): Boolean`, `redo(): Boolean`
- **Explicit Auto-Cutter Studio**:
  - `resegmentAutocut(config: AutoCutConfig): AutoCutReport`
  - `applyAutocutPreset(preset: AutoCutPreset): AutoCutReport`
  - `toggleCutRegionKeep(regionId: ULong): AutoCutReport`
  - `updateCutRegionBounds(regionId: ULong, startSample: ULong, endSample: ULong, snapZeroCrossing: Boolean): AutoCutReport`
  - `setSkipPreviewEnabled(enabled: Boolean)`
  - `commitAutocutRipple(microCrossfadeMs: UInt): EdlSummary`
  - `commitAutocutSplitAndMute(microCrossfadeMs: UInt): EdlSummary`
- **Real-Time 32-Bit FX Rack**:
  - `updateFxConfig(config: FxRackConfig)`, `getFxConfig(): FxRackConfig`
  - `evaluateEqCurve(bands: List<EqBandConfig>, freqsHz: List<Float>): List<Float>`
  - `captureNoiseProfileRange(startSample: ULong, endSample: ULong): Boolean`, `clearNoiseProfile()`
  - `measureTimelineLufs(): LoudnessSummary`
- **Parallel Offline Export**:
  - `exportTimeline(config: ExportConfig): ExportResult`
  - `getExportProgress(): Float`, `cancelExport()`

---

## 4. Zero-Copy `FastAudioBridge` JNI Contract

### `nativeFillWaveformViewport(engineId, startSample, endSample, pixelWidth, outBuffer): Int`
- `outBuffer`: Direct `ByteBuffer` (`ByteOrder.nativeOrder()`), minimum capacity `pixelWidth * 12` bytes.
- Writes contiguous `[min: f32, max: f32, rms: f32]` triples per pixel column directly into `GetDirectBufferAddress` with zero JNI allocations.

### `nativeFillTelemetry(engineId, outBuffer): Boolean`
- `outBuffer`: Direct `ByteBuffer` (`ByteOrder.nativeOrder()`), minimum capacity `64` bytes.
- Byte layout:

| Byte Offset | Type | Field |
|---|---|---|
| `0..8` | `i64` | `playheadSample` |
| `8..16` | `i64` | `totalTimelineSamples` |
| `16..20` | `f32` | `isPlaying` (`1.0` or `0.0`) |
| `20..24` | `f32` | `peakLeftDb` |
| `24..28` | `f32` | `peakRightDb` |
| `28..32` | `f32` | `rmsLeftDb` |
| `32..36` | `f32` | `rmsRightDb` |
| `36..40` | `f32` | `compGainReductionDb` |
| `40..44` | `f32` | `momentaryLufs` |
| `44..48` | `f32` | `integratedLufs` |
| `48..52` | `f32` | `truePeakDb` |
| `52..56` | `i32` | `xrunCount` |
| `56..60` | `i32` | `hardwareSampleRate` |
| `60..64` | `i32` | `skipPreviewEnabled` (`1` or `0`) |

---

## 5. Semantic API Versioning Policy

`ENGINE_API_VERSION` follows **SemVer (`MAJOR.MINOR.PATCH`)**:
- **MAJOR**: Breaking changes to UniFFI record/enum fields, function signatures, or `FastAudioBridge` DirectByteBuffer byte offsets.
- **MINOR**: Backward-compatible additions (new DSP modules, presets, or optional engine methods).
- **PATCH**: Internal DSP, VAD, or decoder bug fixes and performance optimizations without FFI changes.
