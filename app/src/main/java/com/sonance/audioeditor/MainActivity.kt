package com.sonance.audioeditor

import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.AudioFile
import androidx.compose.material.icons.rounded.AutoFixHigh
import androidx.compose.material.icons.rounded.Equalizer
import androidx.compose.material.icons.rounded.FileUpload
import androidx.compose.material.icons.rounded.Info
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import com.sonance.audioeditor.ui.autocut.AutoCutStudioPanel
import com.sonance.audioeditor.ui.components.TransportAndMeterBar
import com.sonance.audioeditor.ui.components.WaveformCanvas
import com.sonance.audioeditor.ui.export.ExportPanel
import com.sonance.audioeditor.ui.fx.FxRackPanel
import com.sonance.audioeditor.ui.theme.SonanceStudioTheme
import com.sonance.audioeditor.ui.theme.StudioColors
import com.sonance.audioeditor.ui.timeline.TimelineToolsPanel
import com.sonance.audioeditor.viewmodel.AudioEditorViewModel
import com.sonance.audioeditor.viewmodel.StudioTab
import kotlinx.coroutines.delay
import uniffi.audio_core.EngineInfo

class MainActivity : ComponentActivity() {
    private val viewModel: AudioEditorViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            SonanceStudioTheme {
                ZeroCrossStudioApp(viewModel = viewModel)
            }
        }
    }
}

@Composable
fun ZeroCrossStudioApp(viewModel: AudioEditorViewModel) {
    val state by viewModel.uiState.collectAsState()
    val telemetry by viewModel.telemetry.collectAsState()

    var showSplash by remember { mutableStateOf(true) }
    var showAboutDialog by remember { mutableStateOf(false) }

    LaunchedEffect(state.engineInfo) {
        if (state.engineInfo != null) {
            delay(300L)
            showSplash = false
        }
    }

    val openAudioLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument()
    ) { uri ->
        uri?.let { viewModel.importAudioFromUri(it) }
    }

    val exportFileLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.CreateDocument("*/*")
    ) { uri ->
        uri?.let { viewModel.startExportToUri(it) }
    }

    val hasAudio = state.sourceSummary != null
    val selectedClip = state.clips.firstOrNull { it.id.toLong() == state.selectedClipId }
    val selectedCut = state.autoCutReport?.regions?.firstOrNull { it.id.toLong() == state.selectedCutId }

    Box(modifier = Modifier.fillMaxSize().background(StudioColors.CanvasOled)) {
        Scaffold(
            modifier = Modifier
                .fillMaxSize()
                .background(StudioColors.CanvasOled)
                .safeDrawingPadding(),
            containerColor = StudioColors.CanvasOled,
            bottomBar = {
                NavigationBar(containerColor = StudioColors.SurfaceElevated) {
                    NavigationBarItem(
                        selected = state.activeTab == StudioTab.AUTO_CUT,
                        onClick = { viewModel.selectTab(StudioTab.AUTO_CUT) },
                        icon = { Icon(Icons.Rounded.AutoFixHigh, contentDescription = "Auto-Cut") },
                        label = { Text("Auto-Cut", fontSize = 11.sp) },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = StudioColors.CyanAccent,
                            selectedTextColor = StudioColors.CyanAccent,
                            indicatorColor = StudioColors.CyanAccent.copy(alpha = 0.16f)
                        )
                    )
                    NavigationBarItem(
                        selected = state.activeTab == StudioTab.TIMELINE,
                        onClick = { viewModel.selectTab(StudioTab.TIMELINE) },
                        icon = { Icon(Icons.Rounded.Tune, contentDescription = "Timeline") },
                        label = { Text("Timeline", fontSize = 11.sp) },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = StudioColors.CyanAccent,
                            selectedTextColor = StudioColors.CyanAccent,
                            indicatorColor = StudioColors.CyanAccent.copy(alpha = 0.16f)
                        )
                    )
                    NavigationBarItem(
                        selected = state.activeTab == StudioTab.FX_RACK,
                        onClick = { viewModel.selectTab(StudioTab.FX_RACK) },
                        icon = { Icon(Icons.Rounded.Equalizer, contentDescription = "FX Rack") },
                        label = { Text("FX Rack", fontSize = 11.sp) },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = StudioColors.CyanAccent,
                            selectedTextColor = StudioColors.CyanAccent,
                            indicatorColor = StudioColors.CyanAccent.copy(alpha = 0.16f)
                        )
                    )
                    NavigationBarItem(
                        selected = state.activeTab == StudioTab.EXPORT,
                        onClick = { viewModel.selectTab(StudioTab.EXPORT) },
                        icon = { Icon(Icons.Rounded.FileUpload, contentDescription = "Export") },
                        label = { Text("Export", fontSize = 11.sp) },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = StudioColors.AmberAccent,
                            selectedTextColor = StudioColors.AmberAccent,
                            indicatorColor = StudioColors.AmberAccent.copy(alpha = 0.16f)
                        )
                    )
                }
            }
        ) { innerPadding ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(innerPadding)
                    .padding(horizontal = 12.dp, vertical = 8.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                // Top Studio Header with Custom ZeroCross Logo + About Modal Trigger
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(10.dp))
                            .clickable { showAboutDialog = true }
                            .padding(vertical = 2.dp)
                    ) {
                        Image(
                            painter = painterResource(id = R.drawable.ic_zerocross_mark),
                            contentDescription = "ZeroCross Logo",
                            modifier = Modifier.size(34.dp)
                        )
                        Column(modifier = Modifier.padding(start = 8.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    text = "ZEROCROSS",
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.ExtraBold,
                                    letterSpacing = 1.2.sp,
                                    color = StudioColors.TextPrimary
                                )
                                Spacer(modifier = Modifier.width(6.dp))
                                Surface(
                                    color = StudioColors.SurfaceCard,
                                    shape = RoundedCornerShape(4.dp),
                                    border = BorderStroke(1.dp, StudioColors.SurfaceBorder)
                                ) {
                                    Text(
                                        text = "v${BuildConfig.VERSION_NAME}",
                                        fontSize = 9.sp,
                                        fontFamily = FontFamily.Monospace,
                                        color = StudioColors.CyanAccent,
                                        modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp)
                                    )
                                }
                            }
                            Text(
                                text = state.statusBanner ?: "Sub-millisecond Rust Audio Editor",
                                fontSize = 10.sp,
                                fontFamily = FontFamily.Monospace,
                                color = StudioColors.TextSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                    }

                    Row(verticalAlignment = Alignment.CenterVertically) {
                        IconButton(onClick = { showAboutDialog = true }) {
                            Icon(
                                imageVector = Icons.Rounded.Info,
                                contentDescription = "About & Engine Info",
                                tint = StudioColors.TextSecondary
                            )
                        }
                        OutlinedButton(
                            onClick = { openAudioLauncher.launch(arrayOf("audio/*")) },
                            border = BorderStroke(1.dp, StudioColors.CyanAccent)
                        ) {
                            Icon(Icons.Rounded.AudioFile, contentDescription = null, tint = StudioColors.CyanAccent)
                            Text(" Import", fontSize = 12.sp, color = StudioColors.CyanAccent)
                        }
                    }
                }

                // Empty Studio Call-to-Action
                if (!hasAudio && !state.isLoadingAudio) {
                    Surface(
                        color = StudioColors.SurfaceElevated,
                        shape = RoundedCornerShape(14.dp),
                        border = BorderStroke(1.dp, StudioColors.SurfaceBorder),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Column(
                            modifier = Modifier.padding(16.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                            horizontalAlignment = Alignment.CenterHorizontally
                        ) {
                            Image(
                                painter = painterResource(id = R.drawable.ic_zerocross_mark),
                                contentDescription = "ZeroCross Brand Emblem",
                                modifier = Modifier.size(52.dp)
                            )
                            Text(
                                text = "ZeroCross Studio",
                                fontSize = 16.sp,
                                fontWeight = FontWeight.Bold,
                                color = StudioColors.TextPrimary
                            )
                            Text(
                                text = "Sub-millisecond Rust Audio Editor & Surgical Auto-Cutter. Import WAV, FLAC, MP3, AAC/M4A, or OGG.",
                                fontSize = 12.sp,
                                color = StudioColors.TextSecondary
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                Button(
                                    onClick = { openAudioLauncher.launch(arrayOf("audio/*")) },
                                    colors = ButtonDefaults.buttonColors(
                                        containerColor = StudioColors.CyanAccent,
                                        contentColor = StudioColors.CanvasOled
                                    )
                                ) {
                                    Text("Open Audio File", fontWeight = FontWeight.Bold)
                                }
                                OutlinedButton(onClick = { viewModel.loadDemoPodcastSession() }) {
                                    Text("Load Demo Podcast", color = StudioColors.AmberAccent)
                                }
                            }
                        }
                    }
                }

                if (state.isLoadingAudio) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(120.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        CircularProgressIndicator(color = StudioColors.CyanAccent)
                    }
                }

                // 120fps Zero-Copy Waveform Canvas
                WaveformCanvas(
                    engineId = state.engineId,
                    edlVersion = state.edlSummary?.version?.toLong() ?: 0L,
                    totalSamples = state.edlSummary?.totalSamples?.toLong() ?: 0L,
                    sampleRate = state.edlSummary?.sampleRate?.toInt() ?: 48000,
                    viewportStartSample = state.viewportStartSample,
                    viewportEndSample = state.viewportEndSample,
                    playheadSample = telemetry.playheadSample,
                    clips = state.clips,
                    selectedClipId = state.selectedClipId,
                    cutRegions = state.autoCutReport?.regions ?: emptyList(),
                    selectedCutId = state.selectedCutId,
                    showAutoCutOverlays = state.activeTab == StudioTab.AUTO_CUT && state.autoCutReport != null,
                    pauseCompressionActive = state.autoCutConfig.pauseCompression,
                    onViewportChanged = viewModel::updateViewport,
                    onSeekSample = viewModel::seekSample,
                    onSelectClip = viewModel::selectClip,
                    onCutRegionTap = viewModel::onCutRegionTapped,
                    onCutRegionDragBounds = viewModel::updateCutRegionBounds
                )

                // Transport & Stereo Peak/RMS/LUFS Meter Bar
                TransportAndMeterBar(
                    telemetry = telemetry,
                    canUndo = state.edlSummary?.canUndo == true,
                    canRedo = state.edlSummary?.canRedo == true,
                    hasAudio = hasAudio,
                    onTogglePlay = viewModel::togglePlayPause,
                    onRewindZero = viewModel::rewindToStart,
                    onNudgeBack = viewModel::nudgeBack3Sec,
                    onRazorSplit = viewModel::razorSplitAtPlayhead,
                    onUndo = viewModel::undo,
                    onRedo = viewModel::redo
                )

                // Active Studio Mode Panel
                when (state.activeTab) {
                    StudioTab.AUTO_CUT -> AutoCutStudioPanel(
                        config = state.autoCutConfig,
                        activePreset = state.activePreset,
                        report = state.autoCutReport,
                        skipPreviewEnabled = state.skipPreviewEnabled,
                        selectedRegion = selectedCut,
                        sampleRate = state.edlSummary?.sampleRate?.toInt() ?: 48000,
                        onConfigChange = viewModel::updateAutoCutConfig,
                        onPresetSelect = viewModel::selectAutoCutPreset,
                        onToggleSkipPreview = viewModel::setSkipPreviewEnabled,
                        onToggleSelectedRegionKeep = viewModel::toggleCutRegionKeep,
                        onCommitRippleDelete = viewModel::commitAutoCutRipple,
                        onCommitSplitAndMute = viewModel::commitAutoCutSplitAndMute,
                        onDirectExport = { viewModel.selectTab(StudioTab.EXPORT) }
                    )

                    StudioTab.TIMELINE -> TimelineToolsPanel(
                        selectedClip = selectedClip,
                        playheadSample = telemetry.playheadSample,
                        sampleRate = state.edlSummary?.sampleRate?.toInt() ?: 48000,
                        onRazorSplit = viewModel::razorSplitAtPlayhead,
                        onRippleDeleteClip = viewModel::rippleDeleteClip,
                        onDuplicateClip = viewModel::duplicateClip,
                        onToggleMuteClip = viewModel::toggleMuteClip,
                        onTrimClipToPlayheadStart = viewModel::trimClipInToPlayhead,
                        onTrimClipToPlayheadEnd = viewModel::trimClipOutToPlayhead,
                        onSetClipGain = viewModel::setClipGain,
                        onSetClipFades = viewModel::setClipFades,
                        onZoomIn = viewModel::zoomIn,
                        onZoomOut = viewModel::zoomOut,
                        onZoomFit = viewModel::zoomFitAll
                    )

                    StudioTab.FX_RACK -> FxRackPanel(
                        fxConfig = state.fxConfig,
                        eqCurveDb = state.eqCurveDb,
                        compGainReductionDb = telemetry.compGainReductionDb,
                        integratedLufs = if (state.analyzedLufs > -69f) state.analyzedLufs else telemetry.integratedLufs,
                        truePeakDb = if (state.analyzedTruePeak > -90f) state.analyzedTruePeak else telemetry.truePeakDb,
                        onFxConfigChange = viewModel::updateFxConfig,
                        onCaptureNoiseProfile = viewModel::captureNoiseProfileNearPlayhead,
                        onClearNoiseProfile = viewModel::clearNoiseProfile,
                        onMeasureTimelineLufs = viewModel::measureTimelineLufs
                    )

                    StudioTab.EXPORT -> ExportPanel(
                        state = state.exportState,
                        hasAudio = hasAudio,
                        onSettingsChange = viewModel::updateExportSettings,
                        onStartExport = { exportFileLauncher.launch(viewModel.suggestedExportFilename()) },
                        onCancelExport = viewModel::cancelExport
                    )
                }

                Spacer(modifier = Modifier.height(12.dp))
            }
        }

        // Branded Splash Overlay on Cold Start
        AnimatedVisibility(
            visible = showSplash,
            exit = fadeOut()
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(StudioColors.CanvasOled),
                contentAlignment = Alignment.Center
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Image(
                        painter = painterResource(id = R.drawable.ic_zerocross_mark),
                        contentDescription = "ZeroCross Splash Logo",
                        modifier = Modifier.size(96.dp)
                    )
                    Spacer(modifier = Modifier.height(16.dp))
                    Text(
                        text = "ZEROCROSS",
                        fontSize = 26.sp,
                        fontWeight = FontWeight.ExtraBold,
                        letterSpacing = 4.sp,
                        color = StudioColors.TextPrimary
                    )
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = "Sub-millisecond Rust Audio Editor & Surgical Auto-Cutter",
                        fontSize = 12.sp,
                        color = StudioColors.CyanAccent
                    )
                }
            }
        }

        if (showAboutDialog) {
            AboutAndEngineInfoDialog(
                engineInfo = state.engineInfo,
                onDismiss = { showAboutDialog = false }
            )
        }
    }
}

@Composable
private fun AboutAndEngineInfoDialog(
    engineInfo: EngineInfo?,
    onDismiss: () -> Unit
) {
    Dialog(onDismissRequest = onDismiss) {
        Surface(
            color = StudioColors.SurfaceElevated,
            shape = RoundedCornerShape(16.dp),
            border = BorderStroke(1.dp, StudioColors.SurfaceBorder),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.padding(18.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Image(
                        painter = painterResource(id = R.drawable.ic_zerocross_mark),
                        contentDescription = "ZeroCross Logo",
                        modifier = Modifier.size(46.dp)
                    )
                    Spacer(modifier = Modifier.width(12.dp))
                    Column {
                        Text(
                            text = "ZEROCROSS",
                            fontSize = 18.sp,
                            fontWeight = FontWeight.ExtraBold,
                            letterSpacing = 1.5.sp,
                            color = StudioColors.TextPrimary
                        )
                        Text(
                            text = "Sub-millisecond Rust Audio Editor & Surgical Auto-Cutter",
                            fontSize = 11.sp,
                            color = StudioColors.TextSecondary
                        )
                    }
                }

                HorizontalDivider(color = StudioColors.SurfaceBorder)

                Text(
                    text = "VERSION & ENGINE METADATA",
                    fontSize = 10.sp,
                    fontWeight = FontWeight.Bold,
                    color = StudioColors.CyanAccent,
                    letterSpacing = 0.8.sp
                )

                Surface(
                    color = StudioColors.CanvasOled,
                    shape = RoundedCornerShape(10.dp),
                    border = BorderStroke(1.dp, StudioColors.SurfaceBorder)
                ) {
                    Column(
                        modifier = Modifier.padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        MetadataRow("App Version", "v${BuildConfig.VERSION_NAME} (code ${BuildConfig.VERSION_CODE})")
                        MetadataRow("Application ID", BuildConfig.APPLICATION_ID)
                        MetadataRow("Android API", "minSdk 26 • targetSdk 35 • device API ${Build.VERSION.SDK_INT}")
                        MetadataRow("ENGINE_API_VERSION", engineInfo?.engineApiVersion ?: "1.0.0")
                        MetadataRow("Rust Target Arch", engineInfo?.rustTargetArch ?: "detecting…")
                        MetadataRow("Audio Backend", engineInfo?.audioBackend ?: "Oboe / AAudio LowLatency")
                        MetadataRow("VAD Engine", engineInfo?.vadEngine ?: "Initializing…")
                        MetadataRow("Sample Format", engineInfo?.sampleFormat ?: "32-bit Float Internal")
                        MetadataRow("Hardware Rate", "${engineInfo?.hardwareSampleRate ?: 48000u} Hz")
                    }
                }

                engineInfo?.vadStatusMessage?.let { status ->
                    Text(
                        text = "VAD Status: $status",
                        fontSize = 10.sp,
                        fontFamily = FontFamily.Monospace,
                        color = StudioColors.TextSecondary
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End
                ) {
                    TextButton(onClick = onDismiss) {
                        Text("Close", color = StudioColors.CyanAccent, fontWeight = FontWeight.Bold)
                    }
                }
            }
        }
    }
}

@Composable
private fun MetadataRow(label: String, value: String) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = label,
            fontSize = 11.sp,
            color = StudioColors.TextSecondary
        )
        Text(
            text = value,
            fontSize = 11.sp,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.SemiBold,
            color = StudioColors.TextPrimary
        )
    }
}
