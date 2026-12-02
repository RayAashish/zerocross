package com.sonance.audioeditor.viewmodel

import android.app.Application
import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.sonance.audioeditor.audio.AudioFocusManager
import com.sonance.audioeditor.audio.ExportForegroundService
import com.sonance.audioeditor.audio.MediaCodecDecoderBridge
import com.sonance.audioeditor.audio.MediaCodecEncoderBridge
import com.sonance.audioeditor.audio.SafFileManager
import com.sonance.audioeditor.nativebridge.FastAudioBridge
import com.sonance.audioeditor.ui.components.TelemetrySnapshot
import com.sonance.audioeditor.ui.export.ExportUiSettings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.audio_core.AudioEngine
import uniffi.audio_core.AutoCutConfig
import uniffi.audio_core.AutoCutMode
import uniffi.audio_core.AutoCutPreset
import uniffi.audio_core.AutoCutReport
import uniffi.audio_core.ClipSegment
import uniffi.audio_core.CompressorConfig
import uniffi.audio_core.EdlSummary
import uniffi.audio_core.EngineException
import uniffi.audio_core.EngineInfo
import uniffi.audio_core.EqBandConfig
import uniffi.audio_core.EqBandKind
import uniffi.audio_core.ExportConfig
import uniffi.audio_core.ExportFormat
import uniffi.audio_core.FadeCurve
import uniffi.audio_core.FxRackConfig
import uniffi.audio_core.GateConfig
import uniffi.audio_core.LimiterConfig
import uniffi.audio_core.LufsTarget
import uniffi.audio_core.SourceSummary
import java.io.File
import java.nio.ByteOrder
import kotlin.math.pow

enum class StudioTab {
    AUTO_CUT,
    TIMELINE,
    FX_RACK,
    EXPORT
}

data class StudioUiState(
    val engineId: Long = 0L,
    val engineInfo: EngineInfo? = null,
    val activeTab: StudioTab = StudioTab.AUTO_CUT,
    val sourceSummary: SourceSummary? = null,
    val edlSummary: EdlSummary? = null,
    val clips: List<ClipSegment> = emptyList(),
    val selectedClipId: Long? = null,
    val viewportStartSample: Long = 0L,
    val viewportEndSample: Long = 48000L,
    val isLoadingAudio: Boolean = false,
    val statusBanner: String? = null,
    val autoCutConfig: AutoCutConfig = defaultAutoCutConfig(),
    val activePreset: AutoCutPreset = AutoCutPreset.NATURAL_VOICEOVER,
    val autoCutReport: AutoCutReport? = null,
    val selectedCutId: Long? = null,
    val skipPreviewEnabled: Boolean = false,
    val fxConfig: FxRackConfig = defaultFxConfig(),
    val eqCurveDb: List<Float> = List(48) { 0f },
    val analyzedLufs: Float = -70f,
    val analyzedTruePeak: Float = -96f,
    val exportState: ExportUiSettings = ExportUiSettings()
)

class AudioEditorViewModel(app: Application) : AndroidViewModel(app) {

    private val _uiState = MutableStateFlow(StudioUiState())
    val uiState: StateFlow<StudioUiState> = _uiState.asStateFlow()

    private val _telemetry = MutableStateFlow(TelemetrySnapshot())
    val telemetry: StateFlow<TelemetrySnapshot> = _telemetry.asStateFlow()

    private val telemetryDirectBuf = FastAudioBridge.allocateTelemetryBuffer()
    private val eqFreqGrid: List<Float> = List(48) { i ->
        20f * 1000f.pow(i.toFloat() / 47f)
    }

    private var engine: AudioEngine? = null
    private var exportJob: Job? = null

    private val audioManager = app.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val audioFocusManager = AudioFocusManager(
        context = app,
        onFocusLost = { engine?.pause() },
        onFocusDuck = { duck -> engine?.setDuckGain(if (duck) 0.25f else 1.0f) },
        onFocusRegained = { engine?.setDuckGain(1.0f) }
    )

    private var initialDevicesReported = false
    private val deviceCallback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
            if (!initialDevicesReported) {
                initialDevicesReported = true
                return
            }
            engine?.notifyAudioRouteChanged()
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
            engine?.notifyAudioRouteChanged()
        }
    }

    init {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            audioManager.registerAudioDeviceCallback(deviceCallback, null)
        }
        initEngine()
        startTelemetryLoop()
    }

    private fun initEngine() {
        viewModelScope.launch(Dispatchers.IO) {
            val ctx = getApplication<Application>()
            val cacheDir = File(ctx.cacheDir, "sonance_mmap").apply { mkdirs() }.absolutePath
            val vadPath = SafFileManager.ensureModelAssetExtracted(ctx)
            val created = AudioEngine(cacheDir, vadPath)
            engine = created
            val info = created.getEngineInfo()
            val eqCurve = created.evaluateEqCurve(_uiState.value.fxConfig.eqBands, eqFreqGrid)
            _uiState.update {
                it.copy(
                    engineId = created.engineId().toLong(),
                    engineInfo = info,
                    eqCurveDb = eqCurve,
                    statusBanner = "${info.vadEngine} • ${info.audioBackend}"
                )
            }
        }
    }

    private fun startTelemetryLoop() {
        viewModelScope.launch(Dispatchers.Main.immediate) {
            while (isActive) {
                val id = _uiState.value.engineId
                if (id > 0L) {
                    telemetryDirectBuf.clear()
                    telemetryDirectBuf.order(ByteOrder.nativeOrder())
                    if (FastAudioBridge.nativeFillTelemetry(id, telemetryDirectBuf)) {
                        telemetryDirectBuf.position(0)
                        val playhead = telemetryDirectBuf.long
                        val total = telemetryDirectBuf.long
                        val isPlaying = telemetryDirectBuf.float > 0.5f
                        val peakL = telemetryDirectBuf.float
                        val peakR = telemetryDirectBuf.float
                        val rmsL = telemetryDirectBuf.float
                        val rmsR = telemetryDirectBuf.float
                        val grDb = telemetryDirectBuf.float
                        val mLufs = telemetryDirectBuf.float
                        val iLufs = telemetryDirectBuf.float
                        val tpDb = telemetryDirectBuf.float
                        val xruns = telemetryDirectBuf.int
                        val sr = telemetryDirectBuf.int
                        val skipPrev = telemetryDirectBuf.int != 0

                        _telemetry.value = TelemetrySnapshot(
                            playheadSample = playhead,
                            totalSamples = total,
                            isPlaying = isPlaying,
                            peakLeftDb = peakL,
                            peakRightDb = peakR,
                            rmsLeftDb = rmsL,
                            rmsRightDb = rmsR,
                            compGainReductionDb = grDb,
                            momentaryLufs = mLufs,
                            integratedLufs = iLufs,
                            truePeakDb = tpDb,
                            xrunCount = xruns,
                            sampleRate = sr,
                            skipPreviewActive = skipPrev
                        )
                    }
                }
                delay(16L) // ~60Hz lock-free DirectByteBuffer metering poll
            }
        }
    }

    fun selectTab(tab: StudioTab) {
        _uiState.update { it.copy(activeTab = tab) }
    }

    fun loadDemoPodcastSession() {
        val eng = engine ?: return
        viewModelScope.launch {
            _uiState.update { it.copy(isLoadingAudio = true, statusBanner = "Synthesizing studio podcast session…") }
            val result = withContext(Dispatchers.IO) {
                runCatching { eng.generateDemoSpeechTrack() }
            }
            result.onSuccess { summary ->
                onSourceLoaded(eng, summary)
            }.onFailure { err ->
                _uiState.update {
                    it.copy(isLoadingAudio = false, statusBanner = "Demo load failed: ${err.message}")
                }
            }
        }
    }

    fun importAudioFromUri(uri: Uri) {
        val eng = engine ?: return
        val ctx = getApplication<Application>()
        viewModelScope.launch {
            _uiState.update { it.copy(isLoadingAudio = true, statusBanner = "Decoding into mmap cache…") }
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val staged = SafFileManager.stageUriToCache(ctx, uri)
                    try {
                        eng.importAudioFile(staged.file.absolutePath, staged.displayName)
                    } catch (_: EngineException.NeedsPlatformFallback) {
                        val rawOut = File(ctx.cacheDir, "sonance_mmap/fallback_${System.currentTimeMillis()}.f32")
                        val decoded = MediaCodecDecoderBridge.decodeToStereoF32File(staged.file.absolutePath, rawOut)
                        eng.importRawStereoF32(
                            rawF32Path = decoded.rawStereoF32File.absolutePath,
                            sampleRate = decoded.sampleRate.toUInt(),
                            originalChannels = 2u.toUShort(),
                            displayName = staged.displayName,
                            usedPlatformFallback = true
                        )
                    }
                }
            }
            result.onSuccess { summary ->
                onSourceLoaded(eng, summary)
            }.onFailure { err ->
                _uiState.update {
                    it.copy(isLoadingAudio = false, statusBanner = "Import failed: ${err.message}")
                }
            }
        }
    }

    private suspend fun onSourceLoaded(eng: AudioEngine, summary: SourceSummary) {
        val (clips, edlInfo, report) = withContext(Dispatchers.IO) {
            val c = eng.getClips()
            val e = eng.getEdlInfo()
            val rep = eng.resegmentAutocut(_uiState.value.autoCutConfig)
            Triple(c, e, rep)
        }
        val total = edlInfo.totalSamples.toLong().coerceAtLeast(1024L)
        _uiState.update {
            it.copy(
                isLoadingAudio = false,
                sourceSummary = summary,
                edlSummary = edlInfo,
                clips = clips,
                selectedClipId = clips.firstOrNull()?.id?.toLong(),
                viewportStartSample = 0L,
                viewportEndSample = total,
                autoCutReport = report,
                selectedCutId = null,
                skipPreviewEnabled = false,
                statusBanner = buildString {
                    append("${summary.name} • ${summary.sampleRate}Hz")
                    if (summary.usedPlatformFallback) append(" (MediaCodec)")
                    append(" • ${report.activeCutsCount} silence zones")
                }
            )
        }
    }

    fun togglePlayPause() {
        val eng = engine ?: return
        val currentlyPlaying = _telemetry.value.isPlaying
        if (!currentlyPlaying) {
            audioFocusManager.requestFocus()
        }
        val next = eng.togglePlayPause()
        if (!next) {
            audioFocusManager.abandonFocus()
        }
    }

    fun seekSample(sample: Long) {
        engine?.seek(sample.coerceAtLeast(0L).toULong())
    }

    fun rewindToStart() = seekSample(0L)

    fun nudgeBack3Sec() {
        val sr = _telemetry.value.sampleRate.coerceAtLeast(8000).toLong()
        val target = (_telemetry.value.playheadSample - sr * 3L).coerceAtLeast(0L)
        seekSample(target)
    }

    fun updateViewport(startSample: Long, endSample: Long) {
        _uiState.update {
            it.copy(viewportStartSample = startSample, viewportEndSample = endSample)
        }
    }

    fun zoomIn() {
        val st = _uiState.value
        val span = (st.viewportEndSample - st.viewportStartSample).coerceAtLeast(512L)
        val center = _telemetry.value.playheadSample.coerceIn(st.viewportStartSample, st.viewportEndSample)
        val newSpan = (span / 2L).coerceAtLeast(256L)
        val total = (st.edlSummary?.totalSamples?.toLong() ?: span).coerceAtLeast(256L)
        var ns = (center - newSpan / 2L).coerceAtLeast(0L)
        var ne = (ns + newSpan).coerceAtMost(total)
        if (ne - ns < newSpan) ns = (ne - newSpan).coerceAtLeast(0L)
        updateViewport(ns, ne)
    }

    fun zoomOut() {
        val st = _uiState.value
        val span = (st.viewportEndSample - st.viewportStartSample).coerceAtLeast(512L)
        val total = (st.edlSummary?.totalSamples?.toLong() ?: span).coerceAtLeast(1024L)
        val newSpan = (span * 2L).coerceAtMost(total)
        val mid = (st.viewportStartSample + st.viewportEndSample) / 2L
        var ns = (mid - newSpan / 2L).coerceAtLeast(0L)
        val ne = (ns + newSpan).coerceAtMost(total)
        if (ne == total) ns = (total - newSpan).coerceAtLeast(0L)
        updateViewport(ns, ne)
    }

    fun zoomFitAll() {
        val total = _uiState.value.edlSummary?.totalSamples?.toLong()?.coerceAtLeast(1024L) ?: return
        updateViewport(0L, total)
    }

    fun selectClip(clipId: Long) {
        _uiState.update { it.copy(selectedClipId = clipId) }
    }

    fun razorSplitAtPlayhead() {
        val eng = engine ?: return
        val ph = _telemetry.value.playheadSample.toULong()
        if (eng.razorSplitAt(ph)) refreshEdlState(eng)
    }

    fun rippleDeleteClip(clipId: Long) {
        val eng = engine ?: return
        if (eng.rippleDeleteClip(clipId.toULong())) {
            refreshEdlState(eng)
        }
    }

    fun duplicateClip(clipId: Long) {
        val eng = engine ?: return
        val newId = eng.duplicateClip(clipId.toULong())
        if (newId != null) {
            _uiState.update { it.copy(selectedClipId = newId.toLong()) }
            refreshEdlState(eng)
        }
    }

    fun toggleMuteClip(clipId: Long) {
        val eng = engine ?: return
        if (eng.toggleClipMute(clipId.toULong())) refreshEdlState(eng)
    }

    fun trimClipInToPlayhead(clip: ClipSegment) {
        val eng = engine ?: return
        val ph = _telemetry.value.playheadSample.toULong()
        val cStart = clip.timelinePosSample
        val cEnd = cStart + (clip.sourceEndSample - clip.sourceStartSample)
        if (ph <= cStart || ph >= cEnd) return
        val delta = ph - cStart
        if (eng.trimClip(clip.id, clip.sourceStartSample + delta, clip.sourceEndSample, ph)) {
            refreshEdlState(eng)
        }
    }

    fun trimClipOutToPlayhead(clip: ClipSegment) {
        val eng = engine ?: return
        val ph = _telemetry.value.playheadSample.toULong()
        val cStart = clip.timelinePosSample
        val cEnd = cStart + (clip.sourceEndSample - clip.sourceStartSample)
        if (ph <= cStart || ph >= cEnd) return
        val keepLen = ph - cStart
        if (eng.trimClip(clip.id, clip.sourceStartSample, clip.sourceStartSample + keepLen, cStart)) {
            refreshEdlState(eng)
        }
    }

    fun setClipGain(clipId: Long, gainDb: Float) {
        val eng = engine ?: return
        if (eng.setClipGain(clipId.toULong(), gainDb)) refreshEdlState(eng)
    }

    fun setClipFades(clipId: Long, fadeInSamples: Long, fadeOutSamples: Long, curve: FadeCurve) {
        val eng = engine ?: return
        if (eng.setClipFades(
                clipId.toULong(),
                fadeInSamples.coerceAtLeast(0L).toULong(),
                fadeOutSamples.coerceAtLeast(0L).toULong(),
                curve
            )
        ) {
            refreshEdlState(eng)
        }
    }

    fun undo() {
        val eng = engine ?: return
        if (eng.undo()) refreshEdlState(eng)
    }

    fun redo() {
        val eng = engine ?: return
        if (eng.redo()) refreshEdlState(eng)
    }

    private fun refreshEdlState(eng: AudioEngine) {
        val clips = eng.getClips()
        val edl = eng.getEdlInfo()
        val total = edl.totalSamples.toLong().coerceAtLeast(1024L)
        _uiState.update { st ->
            val curSel = st.selectedClipId
            val validSel = if (clips.any { it.id.toLong() == curSel }) curSel else clips.firstOrNull()?.id?.toLong()
            val vEnd = st.viewportEndSample.coerceIn(256L, total)
            val vStart = st.viewportStartSample.coerceAtMost((vEnd - 256L).coerceAtLeast(0L))
            st.copy(
                clips = clips,
                edlSummary = edl,
                selectedClipId = validSel,
                viewportStartSample = vStart,
                viewportEndSample = if (total < st.viewportEndSample || st.viewportEndSample == 0L) total else vEnd
            )
        }
    }

    // ==================== FLAGSHIP AUTO-CUTTER ====================

    fun updateAutoCutConfig(config: AutoCutConfig) {
        val eng = engine ?: return
        val report = eng.resegmentAutocut(config)
        _uiState.update {
            it.copy(
                autoCutConfig = config,
                activePreset = AutoCutPreset.CUSTOM,
                autoCutReport = report
            )
        }
    }

    fun selectAutoCutPreset(preset: AutoCutPreset) {
        val eng = engine ?: return
        val report = eng.applyAutocutPreset(preset)
        val presetCfg = when (preset) {
            AutoCutPreset.TIGHT_PODCAST -> AutoCutConfig(
                AutoCutMode.AI_SPEECH_VAD, true, -34f, 280u, 40u, 65u, true, 180u, 8u, true
            )
            AutoCutPreset.NATURAL_VOICEOVER -> defaultAutoCutConfig()
            AutoCutPreset.FAST_REELS -> AutoCutConfig(
                AutoCutMode.AI_SPEECH_VAD, true, -32f, 160u, 30u, 50u, false, 0u, 6u, true
            )
            AutoCutPreset.MUSIC_SAMPLE_TRIM -> AutoCutConfig(
                AutoCutMode.ADAPTIVE_DSP, false, -46f, 350u, 15u, 120u, false, 0u, 12u, true
            )
            AutoCutPreset.CUSTOM -> _uiState.value.autoCutConfig
        }
        _uiState.update {
            it.copy(
                activePreset = preset,
                autoCutConfig = presetCfg,
                autoCutReport = report
            )
        }
    }

    fun onCutRegionTapped(regionId: Long) {
        val eng = engine ?: return
        val currentSel = _uiState.value.selectedCutId
        if (currentSel == regionId) {
            val report = eng.toggleCutRegionKeep(regionId.toULong())
            _uiState.update { it.copy(autoCutReport = report) }
        } else {
            _uiState.update { it.copy(selectedCutId = regionId) }
        }
    }

    fun toggleCutRegionKeep(regionId: Long) {
        val eng = engine ?: return
        val report = eng.toggleCutRegionKeep(regionId.toULong())
        _uiState.update { it.copy(autoCutReport = report) }
    }

    fun updateCutRegionBounds(regionId: Long, startSample: Long, endSample: Long) {
        val eng = engine ?: return
        val report = eng.updateCutRegionBounds(
            regionId.toULong(),
            startSample.coerceAtLeast(0L).toULong(),
            endSample.coerceAtLeast(startSample + 1L).toULong(),
            _uiState.value.autoCutConfig.zeroCrossingSnap
        )
        _uiState.update { it.copy(autoCutReport = report) }
    }

    fun setSkipPreviewEnabled(enabled: Boolean) {
        val eng = engine ?: return
        eng.setSkipPreviewEnabled(enabled)
        _uiState.update { it.copy(skipPreviewEnabled = enabled) }
    }

    fun commitAutoCutRipple() {
        val eng = engine ?: return
        val xfade = _uiState.value.autoCutConfig.microCrossfadeMs
        val edl = eng.commitAutocutRipple(xfade)
        val clips = eng.getClips()
        val total = edl.totalSamples.toLong().coerceAtLeast(1024L)
        _uiState.update {
            it.copy(
                edlSummary = edl,
                clips = clips,
                autoCutReport = null,
                selectedCutId = null,
                skipPreviewEnabled = false,
                viewportStartSample = 0L,
                viewportEndSample = total,
                statusBanner = "Committed non-destructive Ripple Cut (${edl.clipCount} segments)"
            )
        }
    }

    fun commitAutoCutSplitAndMute() {
        val eng = engine ?: return
        val xfade = _uiState.value.autoCutConfig.microCrossfadeMs
        val edl = eng.commitAutocutSplitAndMute(xfade)
        val clips = eng.getClips()
        _uiState.update {
            it.copy(
                edlSummary = edl,
                clips = clips,
                autoCutReport = null,
                selectedCutId = null,
                skipPreviewEnabled = false,
                statusBanner = "Split & Muted cut zones (${edl.clipCount} segments)"
            )
        }
    }

    // ==================== FX RACK ====================

    fun updateFxConfig(config: FxRackConfig) {
        val eng = engine ?: return
        eng.updateFxConfig(config)
        val curve = eng.evaluateEqCurve(config.eqBands, eqFreqGrid)
        _uiState.update { it.copy(fxConfig = config, eqCurveDb = curve) }
    }

    fun captureNoiseProfileNearPlayhead() {
        val eng = engine ?: return
        val sr = _telemetry.value.sampleRate.coerceAtLeast(8000).toLong()
        val total = _uiState.value.edlSummary?.totalSamples?.toLong() ?: return
        val start = (_telemetry.value.playheadSample - sr / 2L).coerceAtLeast(0L)
        val end = (start + sr).coerceAtMost(total)
        if (eng.captureNoiseProfileRange(start.toULong(), end.toULong())) {
            val updated = eng.getFxConfig()
            _uiState.update {
                it.copy(fxConfig = updated, statusBanner = "Captured STFT spectral noise profile")
            }
        }
    }

    fun clearNoiseProfile() {
        val eng = engine ?: return
        eng.clearNoiseProfile()
        _uiState.update { it.copy(fxConfig = eng.getFxConfig()) }
    }

    fun measureTimelineLufs() {
        val eng = engine ?: return
        viewModelScope.launch {
            val summary = withContext(Dispatchers.IO) { eng.measureTimelineLufs() }
            _uiState.update {
                it.copy(
                    analyzedLufs = summary.integratedLufs,
                    analyzedTruePeak = summary.truePeakDb
                )
            }
        }
    }

    // ==================== EXPORT ====================

    fun updateExportSettings(settings: ExportUiSettings) {
        _uiState.update { it.copy(exportState = settings) }
    }

    fun suggestedExportFilename(): String {
        val base = _uiState.value.sourceSummary?.name?.substringBeforeLast('.') ?: "zerocross_master"
        return when (_uiState.value.exportState.format) {
            ExportFormat.WAV16, ExportFormat.WAV24, ExportFormat.WAV32_FLOAT -> "${base}_master.wav"
            ExportFormat.FLAC16, ExportFormat.FLAC24 -> "${base}_master.flac"
            ExportFormat.AAC_M4A_RAW_F32 -> "${base}_master.m4a"
        }
    }

    fun startExportToUri(destUri: Uri) {
        val eng = engine ?: return
        val ctx = getApplication<Application>()
        val cfg = _uiState.value.exportState
        exportJob?.cancel()

        ExportForegroundService.onCancelRequested = { cancelExport() }

        exportJob = viewModelScope.launch {
            _uiState.update {
                it.copy(exportState = it.exportState.copy(isExporting = true, progress = 0f, errorMessage = null))
            }
            ExportForegroundService.start(ctx, "Exporting ${suggestedExportFilename()}")

            val progressPoller = launch(Dispatchers.Main) {
                while (isActive) {
                    val p = eng.getExportProgress()
                    _uiState.update {
                        it.copy(exportState = it.exportState.copy(progress = p))
                    }
                    ExportForegroundService.updateProgress(ctx, "Exporting Master", (p * 100).toInt())
                    delay(120L)
                }
            }

            val outcome = withContext(Dispatchers.IO) {
                runCatching {
                    val exportDir = File(ctx.cacheDir, "exports").apply { mkdirs() }
                    val isAac = cfg.format == ExportFormat.AAC_M4A_RAW_F32
                    val stagingFile = File(exportDir, "export_tmp_${System.currentTimeMillis()}.${if (isAac) "f32" else "out"}")
                    val targetSr = if (isAac && cfg.sampleRate > 48000) 48000 else cfg.sampleRate

                    val rustRes = eng.exportTimeline(
                        ExportConfig(
                            format = cfg.format,
                            targetSampleRate = targetSr.toUInt(),
                            lufsTarget = cfg.lufsTarget,
                            truePeakCeilingDb = -1.0f,
                            applyFxRack = cfg.applyFxRack,
                            outputPath = stagingFile.absolutePath
                        )
                    )

                    val finalLocalFile = if (isAac) {
                        val m4aFile = File(exportDir, "export_tmp_${System.currentTimeMillis()}.m4a")
                        MediaCodecEncoderBridge.encodeStereoF32ToM4a(
                            rawStereoF32File = stagingFile,
                            sampleRate = targetSr,
                            bitrateBps = 256_000,
                            outputM4aFile = m4aFile,
                            onProgress = {},
                            isCancelled = { !isActive }
                        )
                        stagingFile.delete()
                        m4aFile
                    } else {
                        stagingFile
                    }

                    SafFileManager.copyFileToUri(ctx, finalLocalFile, destUri)
                    finalLocalFile.delete()
                    rustRes
                }
            }

            progressPoller.cancel()
            ExportForegroundService.stop(ctx)

            outcome.onSuccess { res ->
                _uiState.update {
                    it.copy(
                        exportState = it.exportState.copy(
                            isExporting = false,
                            progress = 1f,
                            lastResult = res,
                            errorMessage = null
                        ),
                        statusBanner = "Export saved (${"%.1f".format(res.realtimeSpeedup)}x realtime)"
                    )
                }
            }.onFailure { err ->
                _uiState.update {
                    it.copy(
                        exportState = it.exportState.copy(
                            isExporting = false,
                            errorMessage = err.message ?: "Export failed"
                        )
                    )
                }
            }
        }
    }

    fun cancelExport() {
        engine?.cancelExport()
        exportJob?.cancel()
        ExportForegroundService.stop(getApplication())
        _uiState.update {
            it.copy(exportState = it.exportState.copy(isExporting = false, errorMessage = "Export cancelled"))
        }
    }

    override fun onCleared() {
        super.onCleared()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            audioManager.unregisterAudioDeviceCallback(deviceCallback)
        }
        audioFocusManager.abandonFocus()
        engine?.pause()
    }
}

private fun defaultAutoCutConfig() = AutoCutConfig(
    mode = AutoCutMode.AI_SPEECH_VAD,
    autoAdaptiveThreshold = true,
    thresholdDb = -38.0f,
    minSilenceMs = 450u,
    preRollMs = 45u,
    postRollMs = 80u,
    pauseCompression = true,
    targetPauseMs = 250u,
    microCrossfadeMs = 10u,
    zeroCrossingSnap = true
)

private fun defaultFxConfig() = FxRackConfig(
    eqEnabled = false,
    eqBands = listOf(
        EqBandConfig(EqBandKind.LOW_SHELF, 80f, 0f, 0.707f),
        EqBandConfig(EqBandKind.PEAKING, 250f, 0f, 1.0f),
        EqBandConfig(EqBandKind.PEAKING, 1000f, 0f, 1.0f),
        EqBandConfig(EqBandKind.PEAKING, 4000f, 0f, 1.0f),
        EqBandConfig(EqBandKind.HIGH_SHELF, 10000f, 0f, 0.707f)
    ),
    gate = GateConfig(enabled = false, thresholdDb = -48f, attackMs = 4f, releaseMs = 80f),
    compressor = CompressorConfig(
        enabled = false,
        thresholdDb = -18f,
        ratio = 3.5f,
        attackMs = 8f,
        releaseMs = 120f,
        makeupDb = 2f
    ),
    limiter = LimiterConfig(enabled = true, ceilingDb = -1.0f, lookaheadMs = 3.0f),
    nrEnabled = false,
    nrAttenuationDb = 12f,
    nrHasProfile = false
)
