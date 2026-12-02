package com.sonance.audioeditor.ui.autocut

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.ui.components.formatTimecodeMs
import com.sonance.audioeditor.ui.theme.StudioColors
import uniffi.audio_core.AutoCutConfig
import uniffi.audio_core.AutoCutMode
import uniffi.audio_core.AutoCutPreset
import uniffi.audio_core.AutoCutReport
import uniffi.audio_core.CutRegion
import kotlin.math.roundToInt

@Composable
fun AutoCutStudioPanel(
    config: AutoCutConfig,
    activePreset: AutoCutPreset,
    report: AutoCutReport?,
    skipPreviewEnabled: Boolean,
    selectedRegion: CutRegion?,
    sampleRate: Int,
    onConfigChange: (AutoCutConfig) -> Unit,
    onPresetSelect: (AutoCutPreset) -> Unit,
    onToggleSkipPreview: (Boolean) -> Unit,
    onToggleSelectedRegionKeep: (Long) -> Unit,
    onCommitRippleDelete: () -> Unit,
    onCommitSplitAndMute: () -> Unit,
    onDirectExport: () -> Unit,
    modifier: Modifier = Modifier
) {
    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(StudioColors.SurfaceElevated)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        // Header + Live A/B Skip-Preview Toggle
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Column {
                Text(
                    text = "EXPLICIT AUTO-CUTTER STUDIO",
                    style = MaterialTheme.typography.labelMedium,
                    color = StudioColors.CyanAccent,
                    fontWeight = FontWeight.Bold
                )
                val statusText = when {
                    report == null -> "Ready to segment"
                    report.vadModelActive -> "Silero VAD + DSP (${"%.2f".format(report.resegmentationLatencyUs.toFloat() / 1000f)}ms)"
                    else -> "Adaptive DSP (${"%.2f".format(report.resegmentationLatencyUs.toFloat() / 1000f)}ms) • VAD fallback"
                }
                Text(
                    text = statusText,
                    style = MaterialTheme.typography.labelSmall,
                    color = if (report?.vadModelActive == true) StudioColors.EmeraldKeep else StudioColors.AmberAccent
                )
            }

            // Single-tap Live A/B Skip-Preview Toggle (Original vs Auto-Cut mid-playback)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .clip(RoundedCornerShape(20.dp))
                    .background(StudioColors.SurfaceCard)
                    .clickable { onToggleSkipPreview(!skipPreviewEnabled) }
                    .padding(horizontal = 10.dp, vertical = 5.dp)
            ) {
                Text(
                    text = if (skipPreviewEnabled) "B: CUT PREVIEW" else "A: ORIGINAL",
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    color = if (skipPreviewEnabled) StudioColors.AmberAccent else StudioColors.TextSecondary
                )
                Spacer(modifier = Modifier.width(6.dp))
                Switch(
                    checked = skipPreviewEnabled,
                    onCheckedChange = onToggleSkipPreview,
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = StudioColors.CanvasOled,
                        checkedTrackColor = StudioColors.AmberAccent
                    )
                )
            }
        }

        // Live Telemetry Bar: Original | New | Time Saved | Cuts Count
        if (report != null) {
            Surface(
                color = StudioColors.CanvasOled,
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, StudioColors.SurfaceBorder)
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    TelemetryStat("ORIGINAL", formatTimecodeMs(report.originalDurationMs.toLong()), StudioColors.TextSecondary)
                    TelemetryStat("NEW", formatTimecodeMs(report.newDurationMs.toLong()), StudioColors.CyanAccent)
                    TelemetryStat(
                        "SAVED",
                        "${formatTimecodeMs(report.timeSavedMs.toLong())} (${"%.0f".format(report.timeSavedPercent)}%)",
                        StudioColors.EmeraldKeep
                    )
                    TelemetryStat("CUTS", "${report.activeCutsCount}", StudioColors.AmberAccent)
                }
            }
        }

        // Detection Mode Selector (Mode A: Adaptive DSP vs Mode B: AI Speech-Aware VAD Fusion)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            FilterChip(
                selected = config.mode == AutoCutMode.ADAPTIVE_DSP,
                onClick = { onConfigChange(config.copy(mode = AutoCutMode.ADAPTIVE_DSP)) },
                label = { Text("Mode A: Adaptive DSP", fontSize = 11.sp) },
                colors = FilterChipDefaults.filterChipColors(
                    selectedContainerColor = StudioColors.CyanAccent.copy(alpha = 0.2f),
                    selectedLabelColor = StudioColors.CyanAccent
                ),
                modifier = Modifier.weight(1f)
            )
            FilterChip(
                selected = config.mode == AutoCutMode.AI_SPEECH_VAD,
                onClick = { onConfigChange(config.copy(mode = AutoCutMode.AI_SPEECH_VAD)) },
                label = { Text("Mode B: AI Speech VAD", fontSize = 11.sp) },
                colors = FilterChipDefaults.filterChipColors(
                    selectedContainerColor = StudioColors.IndigoAi.copy(alpha = 0.25f),
                    selectedLabelColor = Color(0xFFB388FF)
                ),
                modifier = Modifier.weight(1f)
            )
        }

        // One-Tap Presets
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            listOf(
                AutoCutPreset.TIGHT_PODCAST to "Tight Podcast",
                AutoCutPreset.NATURAL_VOICEOVER to "Natural VO",
                AutoCutPreset.FAST_REELS to "Fast Reels/YT",
                AutoCutPreset.MUSIC_SAMPLE_TRIM to "Music Trim"
            ).forEach { (preset, label) ->
                FilterChip(
                    selected = activePreset == preset,
                    onClick = { onPresetSelect(preset) },
                    label = { Text(label, fontSize = 11.sp) },
                    colors = FilterChipDefaults.filterChipColors(
                        selectedContainerColor = StudioColors.AmberAccent.copy(alpha = 0.2f),
                        selectedLabelColor = StudioColors.AmberAccent
                    )
                )
            }
        }

        // Selected Cut Region Inspector (Tap region on waveform to toggle Keep vs Cut or drag edges)
        if (selectedRegion != null) {
            Surface(
                color = StudioColors.SurfaceCard,
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(
                    1.dp,
                    if (selectedRegion.excludedKeep) StudioColors.EmeraldKeep else StudioColors.CrimsonCut
                )
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column {
                        val durMs = ((selectedRegion.endSample.toLong() - selectedRegion.startSample.toLong()) * 1000L) /
                            sampleRate.coerceAtLeast(1).toLong()
                        Text(
                            text = "Zone #${selectedRegion.id} (${durMs}ms • ${"%.1f".format(selectedRegion.avgRmsDb)} dBFS)",
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = StudioColors.TextPrimary
                        )
                        Text(
                            text = "Drag handles on waveform to fine-tune edges",
                            fontSize = 10.sp,
                            color = StudioColors.TextSecondary
                        )
                    }
                    OutlinedButton(
                        onClick = { onToggleSelectedRegionKeep(selectedRegion.id.toLong()) },
                        border = BorderStroke(
                            1.dp,
                            if (selectedRegion.excludedKeep) StudioColors.CrimsonCut else StudioColors.EmeraldKeep
                        )
                    ) {
                        Text(
                            text = if (selectedRegion.excludedKeep) "Restore Cut" else "Keep (Exclude)",
                            fontSize = 11.sp,
                            color = if (selectedRegion.excludedKeep) StudioColors.CrimsonCut else StudioColors.EmeraldKeep
                        )
                    }
                }
            }
        }

        // Threshold / Sensitivity Control (Auto-Adaptive Toggle + Slider -60..-10 dB)
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(
                text = if (config.autoAdaptiveThreshold) {
                    "Sensitivity Bias (${"%.1f".format(config.thresholdDb)} dB)"
                } else {
                    "Manual Threshold (${"%.1f".format(config.thresholdDb)} dB)"
                },
                fontSize = 12.sp,
                color = StudioColors.TextPrimary
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Auto-Adaptive", fontSize = 11.sp, color = StudioColors.TextSecondary)
                Spacer(modifier = Modifier.width(6.dp))
                Switch(
                    checked = config.autoAdaptiveThreshold,
                    onCheckedChange = { onConfigChange(config.copy(autoAdaptiveThreshold = it)) }
                )
            }
        }
        Slider(
            value = config.thresholdDb,
            onValueChange = { onConfigChange(config.copy(thresholdDb = it)) },
            valueRange = -60f..-10f,
            colors = SliderDefaults.colors(
                thumbColor = StudioColors.CyanAccent,
                activeTrackColor = StudioColors.CyanAccent
            )
        )

        // Min Silence Duration (100 ms - 5000 ms)
        LabeledSlider(
            label = "Min Silence Duration",
            valueText = "${config.minSilenceMs} ms",
            value = config.minSilenceMs.toFloat(),
            range = 100f..5000f,
            onValueChange = { onConfigChange(config.copy(minSilenceMs = it.roundToInt().coerceIn(100, 5000).toUInt())) }
        )

        // Pre-Roll & Post-Roll Padding (0 - 300 ms)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Box(modifier = Modifier.weight(1f)) {
                LabeledSlider(
                    label = "Pre-Roll",
                    valueText = "${config.preRollMs} ms",
                    value = config.preRollMs.toFloat(),
                    range = 0f..300f,
                    onValueChange = { onConfigChange(config.copy(preRollMs = it.roundToInt().coerceIn(0, 300).toUInt())) }
                )
            }
            Box(modifier = Modifier.weight(1f)) {
                LabeledSlider(
                    label = "Post-Roll",
                    valueText = "${config.postRollMs} ms",
                    value = config.postRollMs.toFloat(),
                    range = 0f..300f,
                    onValueChange = { onConfigChange(config.copy(postRollMs = it.roundToInt().coerceIn(0, 300).toUInt())) }
                )
            }
        }

        // Cut Mode: Hard Cut vs Pause Compression + Target Gap
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Column {
                Text(
                    text = if (config.pauseCompression) "Pause Compression" else "Hard Cut (Remove 100%)",
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    color = StudioColors.TextPrimary
                )
                Text(
                    text = if (config.pauseCompression) {
                        "Compresses long pauses down to ${config.targetPauseMs}ms natural gap"
                    } else {
                        "Removes full detected silence bounded by Pre/Post-Roll"
                    },
                    fontSize = 10.sp,
                    color = StudioColors.TextSecondary
                )
            }
            Switch(
                checked = config.pauseCompression,
                onCheckedChange = {
                    val target = if (it && config.targetPauseMs == 0u) 250u else config.targetPauseMs
                    onConfigChange(config.copy(pauseCompression = it, targetPauseMs = target))
                }
            )
        }
        if (config.pauseCompression) {
            LabeledSlider(
                label = "Retained Natural Gap",
                valueText = "${config.targetPauseMs} ms",
                value = config.targetPauseMs.toFloat(),
                range = 60f..1000f,
                onValueChange = { onConfigChange(config.copy(targetPauseMs = it.roundToInt().coerceIn(60, 1000).toUInt())) }
            )
        }

        // Micro-Crossfade Duration (2 - 20 ms) + Zero-Crossing Snap
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Box(modifier = Modifier.weight(1f)) {
                LabeledSlider(
                    label = "Micro-Crossfade",
                    valueText = "${config.microCrossfadeMs} ms",
                    value = config.microCrossfadeMs.toFloat(),
                    range = 2f..20f,
                    onValueChange = { onConfigChange(config.copy(microCrossfadeMs = it.roundToInt().coerceIn(2, 20).toUInt())) }
                )
            }
            Column(horizontalAlignment = Alignment.End) {
                Text("±2ms ZC Snap", fontSize = 11.sp, color = StudioColors.TextSecondary)
                Switch(
                    checked = config.zeroCrossingSnap,
                    onCheckedChange = { onConfigChange(config.copy(zeroCrossingSnap = it)) }
                )
            }
        }

        // Commit Actions
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Button(
                onClick = onCommitRippleDelete,
                enabled = (report?.activeCutsCount ?: 0u) > 0u,
                colors = ButtonDefaults.buttonColors(
                    containerColor = StudioColors.CyanAccent,
                    contentColor = StudioColors.CanvasOled
                ),
                modifier = Modifier.weight(1.2f)
            ) {
                Text("Apply Ripple Cut", fontSize = 12.sp, fontWeight = FontWeight.Bold)
            }
            OutlinedButton(
                onClick = onCommitSplitAndMute,
                enabled = (report?.activeCutsCount ?: 0u) > 0u,
                modifier = Modifier.weight(1f)
            ) {
                Text("Split & Mute", fontSize = 12.sp)
            }
            OutlinedButton(
                onClick = onDirectExport,
                modifier = Modifier.weight(0.9f)
            ) {
                Text("Export", fontSize = 12.sp, color = StudioColors.AmberAccent)
            }
        }
    }
}

@Composable
private fun TelemetryStat(label: String, value: String, color: Color) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(label, fontSize = 9.sp, color = StudioColors.TextMuted, letterSpacing = 0.6.sp)
        Text(
            text = value,
            fontSize = 12.sp,
            fontWeight = FontWeight.Bold,
            fontFamily = FontFamily.Monospace,
            color = color
        )
    }
}

@Composable
private fun LabeledSlider(
    label: String,
    valueText: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    onValueChange: (Float) -> Unit
) {
    Column {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(label, fontSize = 11.sp, color = StudioColors.TextSecondary)
            Text(
                valueText,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.SemiBold,
                color = StudioColors.TextPrimary
            )
        }
        Slider(
            value = value.coerceIn(range.start, range.endInclusive),
            onValueChange = onValueChange,
            valueRange = range,
            colors = SliderDefaults.colors(
                thumbColor = StudioColors.AmberAccent,
                activeTrackColor = StudioColors.AmberAccent
            )
        )
    }
}
