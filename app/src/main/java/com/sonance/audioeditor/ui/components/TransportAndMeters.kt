package com.sonance.audioeditor.ui.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Redo
import androidx.compose.material.icons.automirrored.rounded.Undo
import androidx.compose.material.icons.rounded.ContentCut
import androidx.compose.material.icons.rounded.FastRewind
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.SkipPrevious
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.ui.theme.StudioColors

data class TelemetrySnapshot(
    val playheadSample: Long = 0L,
    val totalSamples: Long = 0L,
    val isPlaying: Boolean = false,
    val peakLeftDb: Float = -96f,
    val peakRightDb: Float = -96f,
    val rmsLeftDb: Float = -96f,
    val rmsRightDb: Float = -96f,
    val compGainReductionDb: Float = 0f,
    val momentaryLufs: Float = -70f,
    val integratedLufs: Float = -70f,
    val truePeakDb: Float = -96f,
    val xrunCount: Int = 0,
    val sampleRate: Int = 48000,
    val skipPreviewActive: Boolean = false
)

@Composable
fun TransportAndMeterBar(
    telemetry: TelemetrySnapshot,
    canUndo: Boolean,
    canRedo: Boolean,
    hasAudio: Boolean,
    onTogglePlay: () -> Unit,
    onRewindZero: () -> Unit,
    onNudgeBack: () -> Unit,
    onRazorSplit: () -> Unit,
    onUndo: () -> Unit,
    onRedo: () -> Unit,
    modifier: Modifier = Modifier
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        color = StudioColors.SurfaceElevated,
        shape = RoundedCornerShape(14.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, StudioColors.SurfaceBorder)
    ) {
        Column(modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp)) {
            // Stereo Peak/RMS + LUFS + Timecode strip
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Column {
                    Text(
                        text = formatTimecodeMs(
                            samplesToMs(telemetry.playheadSample, telemetry.sampleRate)
                        ),
                        color = StudioColors.CyanAccent,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        fontSize = 18.sp
                    )
                    Text(
                        text = "/ ${formatTimecodeMs(samplesToMs(telemetry.totalSamples, telemetry.sampleRate))}  •  ${telemetry.sampleRate / 1000f}kHz",
                        color = StudioColors.TextSecondary,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 11.sp
                    )
                }

                // Live L/R Level Meters + LUFS Readout
                Column(
                    modifier = Modifier.width(165.dp),
                    verticalArrangement = Arrangement.spacedBy(3.dp)
                ) {
                    StereoMeterStrip(label = "L", peakDb = telemetry.peakLeftDb, rmsDb = telemetry.rmsLeftDb)
                    StereoMeterStrip(label = "R", peakDb = telemetry.peakRightDb, rmsDb = telemetry.rmsRightDb)
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            text = "LUFS ${if (telemetry.momentaryLufs <= -69f) "--" else "%.1f".format(telemetry.momentaryLufs)}",
                            style = MaterialTheme.typography.labelSmall,
                            color = StudioColors.AmberAccent
                        )
                        Text(
                            text = "TP ${if (telemetry.truePeakDb <= -90f) "--" else "%.1f".format(telemetry.truePeakDb)}",
                            style = MaterialTheme.typography.labelSmall,
                            color = if (telemetry.truePeakDb > -1.0f) StudioColors.MeterRed else StudioColors.TextSecondary
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(8.dp))

            // Transport + Quick Edit Row
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = onUndo, enabled = canUndo) {
                        Icon(
                            Icons.AutoMirrored.Rounded.Undo,
                            contentDescription = "Undo",
                            tint = if (canUndo) StudioColors.TextPrimary else StudioColors.TextMuted
                        )
                    }
                    IconButton(onClick = onRedo, enabled = canRedo) {
                        Icon(
                            Icons.AutoMirrored.Rounded.Redo,
                            contentDescription = "Redo",
                            tint = if (canRedo) StudioColors.TextPrimary else StudioColors.TextMuted
                        )
                    }
                    IconButton(onClick = onRazorSplit, enabled = hasAudio) {
                        Icon(
                            Icons.Rounded.ContentCut,
                            contentDescription = "Razor Split at Playhead",
                            tint = if (hasAudio) StudioColors.AmberAccent else StudioColors.TextMuted
                        )
                    }
                }

                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = onRewindZero, enabled = hasAudio) {
                        Icon(
                            Icons.Rounded.SkipPrevious,
                            contentDescription = "To Start",
                            tint = if (hasAudio) StudioColors.TextPrimary else StudioColors.TextMuted
                        )
                    }
                    IconButton(onClick = onNudgeBack, enabled = hasAudio) {
                        Icon(
                            Icons.Rounded.FastRewind,
                            contentDescription = "-3s",
                            tint = if (hasAudio) StudioColors.TextPrimary else StudioColors.TextMuted
                        )
                    }
                    Spacer(modifier = Modifier.width(4.dp))
                    FilledIconButton(
                        onClick = onTogglePlay,
                        enabled = hasAudio,
                        modifier = Modifier
                            .size(48.dp)
                            .clip(CircleShape)
                            .border(
                                1.dp,
                                if (telemetry.isPlaying) StudioColors.AmberAccent else StudioColors.CyanAccent,
                                CircleShape
                            ),
                        colors = IconButtonDefaults.filledIconButtonColors(
                            containerColor = if (telemetry.isPlaying) StudioColors.AmberAccent else StudioColors.CyanAccent,
                            contentColor = StudioColors.CanvasOled,
                            disabledContainerColor = StudioColors.SurfaceCard
                        )
                    ) {
                        Icon(
                            imageVector = if (telemetry.isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                            contentDescription = if (telemetry.isPlaying) "Pause" else "Play",
                            modifier = Modifier.size(28.dp)
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun StereoMeterStrip(
    label: String,
    peakDb: Float,
    rmsDb: Float
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            text = label,
            fontSize = 9.sp,
            fontFamily = FontFamily.Monospace,
            color = StudioColors.TextSecondary,
            modifier = Modifier.width(12.dp)
        )
        Canvas(
            modifier = Modifier
                .weight(1f)
                .height(6.dp)
                .clip(RoundedCornerShape(3.dp))
                .background(StudioColors.CanvasOled)
        ) {
            val w = size.width
            val h = size.height
            val normRms = ((rmsDb + 60f) / 60f).coerceIn(0f, 1f)
            val normPeak = ((peakDb + 60f) / 60f).coerceIn(0f, 1f)

            if (normRms > 0.001f) {
                drawRoundRect(
                    brush = Brush.horizontalGradient(
                        0.0f to StudioColors.MeterGreen,
                        0.75f to StudioColors.MeterYellow,
                        0.95f to StudioColors.MeterRed
                    ),
                    topLeft = Offset.Zero,
                    size = Size(w * normRms, h),
                    cornerRadius = CornerRadius(3f, 3f)
                )
            }
            if (normPeak > 0.01f) {
                val px = (w * normPeak).coerceIn(2f, w - 2f)
                drawRect(
                    color = if (peakDb > -1.0f) StudioColors.MeterRed else StudioColors.TextPrimary,
                    topLeft = Offset(px - 1.5f, 0f),
                    size = Size(3f, h)
                )
            }
        }
    }
}

fun samplesToMs(samples: Long, sampleRate: Int): Long {
    if (sampleRate <= 0) return 0L
    return (samples * 1000L) / sampleRate.toLong()
}

fun formatTimecodeMs(ms: Long): String {
    val clamped = ms.coerceAtLeast(0L)
    val totalSec = clamped / 1000L
    val m = totalSec / 60L
    val s = totalSec % 60L
    val sub = (clamped % 1000L) / 10L
    return "%02d:%02d.%02d".format(m, s, sub)
}
