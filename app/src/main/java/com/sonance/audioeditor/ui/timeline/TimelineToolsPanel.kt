package com.sonance.audioeditor.ui.timeline

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilterChip
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.ui.components.formatTimecodeMs
import com.sonance.audioeditor.ui.components.samplesToMs
import com.sonance.audioeditor.ui.theme.StudioColors
import uniffi.audio_core.ClipSegment
import uniffi.audio_core.FadeCurve
import kotlin.math.roundToLong

@Composable
fun TimelineToolsPanel(
    selectedClip: ClipSegment?,
    playheadSample: Long,
    sampleRate: Int,
    onRazorSplit: () -> Unit,
    onRippleDeleteClip: (Long) -> Unit,
    onDuplicateClip: (Long) -> Unit,
    onToggleMuteClip: (Long) -> Unit,
    onTrimClipToPlayheadStart: (ClipSegment) -> Unit,
    onTrimClipToPlayheadEnd: (ClipSegment) -> Unit,
    onSetClipGain: (Long, Float) -> Unit,
    onSetClipFades: (Long, Long, Long, FadeCurve) -> Unit,
    onZoomIn: () -> Unit,
    onZoomOut: () -> Unit,
    onZoomFit: () -> Unit,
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
        // Quick Zoom & Action Ribbon
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            OutlinedButton(onClick = onZoomIn) { Text("Zoom +", fontSize = 11.sp) }
            OutlinedButton(onClick = onZoomOut) { Text("Zoom -", fontSize = 11.sp) }
            OutlinedButton(onClick = onZoomFit) { Text("Fit All", fontSize = 11.sp) }
            OutlinedButton(onClick = onRazorSplit) {
                Text("Razor @ Playhead", fontSize = 11.sp, color = StudioColors.AmberAccent)
            }
        }

        if (selectedClip == null) {
            Surface(
                color = StudioColors.SurfaceCard,
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, StudioColors.SurfaceBorder)
            ) {
                Text(
                    text = "Tap any clip on the waveform to edit Gain, Fades (Linear/Log/S-Curve), Trim, Duplicate, or Ripple Delete.",
                    fontSize = 12.sp,
                    color = StudioColors.TextSecondary,
                    modifier = Modifier.padding(12.dp)
                )
            }
            return@Column
        }

        val clipDurSamples = (selectedClip.sourceEndSample.toLong() - selectedClip.sourceStartSample.toLong()).coerceAtLeast(1L)
        val clipDurMs = samplesToMs(clipDurSamples, sampleRate)
        val clipStartMs = samplesToMs(selectedClip.timelinePosSample.toLong(), sampleRate)
        val maxFadeMs = (clipDurMs / 2L).coerceIn(50L, 4000L).toFloat()

        Surface(
            color = StudioColors.SurfaceCard,
            shape = RoundedCornerShape(10.dp),
            border = BorderStroke(1.dp, StudioColors.CyanAccent.copy(alpha = 0.4f))
        ) {
            Column(
                modifier = Modifier.padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = "CLIP #${selectedClip.id}  •  Start ${formatTimecodeMs(clipStartMs)}  •  Dur ${formatTimecodeMs(clipDurMs)}",
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        color = StudioColors.CyanAccent
                    )
                }

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    OutlinedButton(onClick = { onTrimClipToPlayheadStart(selectedClip) }) {
                        Text("Trim In", fontSize = 11.sp)
                    }
                    OutlinedButton(onClick = { onTrimClipToPlayheadEnd(selectedClip) }) {
                        Text("Trim Out", fontSize = 11.sp)
                    }
                    OutlinedButton(onClick = { onDuplicateClip(selectedClip.id.toLong()) }) {
                        Text("Duplicate", fontSize = 11.sp)
                    }
                    OutlinedButton(onClick = { onToggleMuteClip(selectedClip.id.toLong()) }) {
                        Text(
                            text = if (selectedClip.muted) "Unmute" else "Mute",
                            fontSize = 11.sp,
                            color = if (selectedClip.muted) StudioColors.EmeraldKeep else StudioColors.AmberAccent
                        )
                    }
                    OutlinedButton(onClick = { onRippleDeleteClip(selectedClip.id.toLong()) }) {
                        Text("Ripple Del", fontSize = 11.sp, color = StudioColors.CrimsonCut)
                    }
                }

                // Per-Clip Gain
                Text(
                    text = "Clip Gain: ${"%+.1f".format(selectedClip.gainDb)} dB",
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                    color = StudioColors.TextPrimary
                )
                Slider(
                    value = selectedClip.gainDb.coerceIn(-24f, 18f),
                    onValueChange = { onSetClipGain(selectedClip.id.toLong(), it) },
                    valueRange = -24f..18f,
                    colors = SliderDefaults.colors(
                        thumbColor = StudioColors.CyanAccent,
                        activeTrackColor = StudioColors.CyanAccent
                    )
                )

                // Fade In & Fade Out
                val fadeInMs = samplesToMs(selectedClip.fadeInSamples.toLong(), sampleRate).toFloat()
                val fadeOutMs = samplesToMs(selectedClip.fadeOutSamples.toLong(), sampleRate).toFloat()

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "Fade In: ${fadeInMs.toInt()} ms",
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            color = StudioColors.TextSecondary
                        )
                        Slider(
                            value = fadeInMs.coerceIn(0f, maxFadeMs),
                            onValueChange = { ms ->
                                val s = ((ms * sampleRate) / 1000f).roundToLong()
                                onSetClipFades(
                                    selectedClip.id.toLong(),
                                    s,
                                    selectedClip.fadeOutSamples.toLong(),
                                    selectedClip.fadeCurve
                                )
                            },
                            valueRange = 0f..maxFadeMs
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "Fade Out: ${fadeOutMs.toInt()} ms",
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            color = StudioColors.TextSecondary
                        )
                        Slider(
                            value = fadeOutMs.coerceIn(0f, maxFadeMs),
                            onValueChange = { ms ->
                                val s = ((ms * sampleRate) / 1000f).roundToLong()
                                onSetClipFades(
                                    selectedClip.id.toLong(),
                                    selectedClip.fadeInSamples.toLong(),
                                    s,
                                    selectedClip.fadeCurve
                                )
                            },
                            valueRange = 0f..maxFadeMs
                        )
                    }
                }

                // Fade Curve Selector
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    listOf(
                        FadeCurve.LINEAR to "Linear",
                        FadeCurve.LOGARITHMIC to "Log",
                        FadeCurve.S_CURVE to "S-Curve"
                    ).forEach { (curve, label) ->
                        FilterChip(
                            selected = selectedClip.fadeCurve == curve,
                            onClick = {
                                onSetClipFades(
                                    selectedClip.id.toLong(),
                                    selectedClip.fadeInSamples.toLong(),
                                    selectedClip.fadeOutSamples.toLong(),
                                    curve
                                )
                            },
                            label = { Text(label, fontSize = 11.sp) },
                            modifier = Modifier.weight(1f)
                        )
                    }
                }
            }
        }
        Spacer(modifier = Modifier.height(2.dp))
    }
}
