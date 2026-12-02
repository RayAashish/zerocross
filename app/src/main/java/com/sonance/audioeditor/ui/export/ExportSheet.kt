package com.sonance.audioeditor.ui.export

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.ui.theme.StudioColors
import uniffi.audio_core.ExportFormat
import uniffi.audio_core.ExportResult
import uniffi.audio_core.LufsTarget

data class ExportUiSettings(
    val format: ExportFormat = ExportFormat.WAV24,
    val sampleRate: Int = 48000,
    val lufsTarget: LufsTarget = LufsTarget.MINUS16,
    val applyFxRack: Boolean = true,
    val isExporting: Boolean = false,
    val progress: Float = 0f,
    val lastResult: ExportResult? = null,
    val errorMessage: String? = null
)

@Composable
fun ExportPanel(
    state: ExportUiSettings,
    hasAudio: Boolean,
    onSettingsChange: (ExportUiSettings) -> Unit,
    onStartExport: () -> Unit,
    onCancelExport: () -> Unit,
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
        Text(
            text = "PARALLEL MULTI-CORE EXPORT",
            fontSize = 11.sp,
            fontWeight = FontWeight.Bold,
            color = StudioColors.CyanAccent
        )

        // Format Picker
        Text("Format & Bit Depth", fontSize = 11.sp, color = StudioColors.TextSecondary)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            listOf(
                ExportFormat.WAV16 to "WAV 16",
                ExportFormat.WAV24 to "WAV 24",
                ExportFormat.WAV32_FLOAT to "WAV 32f"
            ).forEach { (fmt, label) ->
                FilterChip(
                    selected = state.format == fmt,
                    onClick = { onSettingsChange(state.copy(format = fmt)) },
                    label = { Text(label, fontSize = 11.sp) },
                    modifier = Modifier.weight(1f)
                )
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            listOf(
                ExportFormat.FLAC16 to "FLAC 16",
                ExportFormat.FLAC24 to "FLAC 24",
                ExportFormat.AAC_M4A_RAW_F32 to "AAC / M4A"
            ).forEach { (fmt, label) ->
                FilterChip(
                    selected = state.format == fmt,
                    onClick = { onSettingsChange(state.copy(format = fmt)) },
                    label = { Text(label, fontSize = 11.sp) },
                    modifier = Modifier.weight(1f)
                )
            }
        }

        // Sample Rate
        Text("Sample Rate (Rubato Sinc Resampling)", fontSize = 11.sp, color = StudioColors.TextSecondary)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            listOf(44100 to "44.1 kHz", 48000 to "48 kHz", 96000 to "96 kHz").forEach { (sr, label) ->
                FilterChip(
                    selected = state.sampleRate == sr,
                    onClick = { onSettingsChange(state.copy(sampleRate = sr)) },
                    label = { Text(label, fontSize = 11.sp) },
                    modifier = Modifier.weight(1f)
                )
            }
        }

        // EBU R128 LUFS Normalization Target
        Text("Loudness Normalization (-1.0 dBTP True-Peak Ceiling)", fontSize = 11.sp, color = StudioColors.TextSecondary)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            listOf(
                LufsTarget.NONE to "Off",
                LufsTarget.MINUS14 to "-14 LUFS",
                LufsTarget.MINUS16 to "-16 LUFS",
                LufsTarget.MINUS23 to "-23 LUFS"
            ).forEach { (target, label) ->
                FilterChip(
                    selected = state.lufsTarget == target,
                    onClick = { onSettingsChange(state.copy(lufsTarget = target)) },
                    label = { Text(label, fontSize = 10.sp) },
                    modifier = Modifier.weight(1f)
                )
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text("Apply Active 32-Bit FX Rack", fontSize = 12.sp, color = StudioColors.TextPrimary)
            Switch(
                checked = state.applyFxRack,
                onCheckedChange = { onSettingsChange(state.copy(applyFxRack = it)) }
            )
        }

        if (state.isExporting) {
            LinearProgressIndicator(
                progress = { state.progress.coerceIn(0f, 1f) },
                color = StudioColors.CyanAccent,
                trackColor = StudioColors.CanvasOled,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(8.dp)
                    .clip(RoundedCornerShape(4.dp))
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    "Rendering ${(state.progress * 100).toInt()}%…",
                    fontSize = 12.sp,
                    fontFamily = FontFamily.Monospace,
                    color = StudioColors.CyanAccent
                )
                OutlinedButton(onClick = onCancelExport) {
                    Text("Cancel", color = StudioColors.CrimsonCut, fontSize = 12.sp)
                }
            }
        } else {
            Button(
                onClick = onStartExport,
                enabled = hasAudio,
                colors = ButtonDefaults.buttonColors(
                    containerColor = StudioColors.AmberAccent,
                    contentColor = StudioColors.CanvasOled
                ),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text("Render & Save via SAF", fontWeight = FontWeight.Bold)
            }
        }

        state.lastResult?.let { res ->
            Surface(
                color = StudioColors.SurfaceCard,
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, StudioColors.EmeraldKeep.copy(alpha = 0.6f))
            ) {
                Column(modifier = Modifier.padding(10.dp)) {
                    Text(
                        "Export Complete (${"%.1f".format(res.realtimeSpeedup)}x realtime • ${res.renderTimeMs}ms)",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Bold,
                        color = StudioColors.EmeraldKeep
                    )
                    Spacer(modifier = Modifier.height(2.dp))
                    Text(
                        "LUFS: ${"%.1f".format(res.measuredLufs)}  •  True Peak: ${"%.1f".format(res.measuredTruePeakDb)} dBTP  •  ${res.sampleRate}Hz",
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        color = StudioColors.TextSecondary
                    )
                }
            }
        }

        state.errorMessage?.let { err ->
            Text(err, fontSize = 11.sp, color = StudioColors.CrimsonCut)
        }
    }
}
