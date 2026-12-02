package com.sonance.audioeditor.ui.fx

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilterChip
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.ui.theme.StudioColors
import uniffi.audio_core.EqBandConfig
import uniffi.audio_core.FxRackConfig
import kotlin.math.ln
import kotlin.math.pow

@Composable
fun FxRackPanel(
    fxConfig: FxRackConfig,
    eqCurveDb: List<Float>,
    compGainReductionDb: Float,
    integratedLufs: Float,
    truePeakDb: Float,
    onFxConfigChange: (FxRackConfig) -> Unit,
    onCaptureNoiseProfile: () -> Unit,
    onClearNoiseProfile: () -> Unit,
    onMeasureTimelineLufs: () -> Unit,
    modifier: Modifier = Modifier
) {
    var selectedBandIndex by remember { mutableIntStateOf(0) }
    val bandNames = remember { listOf("Low Shelf", "Low-Mid", "Mid", "High-Mid", "High Shelf") }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(StudioColors.SurfaceElevated)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        // 1. 5-Band Parametric EQ Module
        ModuleCard(
            title = "5-BAND PARAMETRIC EQ",
            enabled = fxConfig.eqEnabled,
            onToggle = { onFxConfigChange(fxConfig.copy(eqEnabled = it)) }
        ) {
            // Interactive EQ frequency response curve
            Canvas(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(100.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(StudioColors.CanvasOled)
            ) {
                val w = size.width
                val h = size.height
                val zeroY = h * 0.5f

                // 0 dB line & +/- 12 dB lines
                drawLine(StudioColors.SurfaceBorder, Offset(0f, zeroY), Offset(w, zeroY), strokeWidth = 1f)
                drawLine(StudioColors.SurfaceBorder.copy(alpha = 0.5f), Offset(0f, h * 0.25f), Offset(w, h * 0.25f), strokeWidth = 1f)
                drawLine(StudioColors.SurfaceBorder.copy(alpha = 0.5f), Offset(0f, h * 0.75f), Offset(w, h * 0.75f), strokeWidth = 1f)

                if (eqCurveDb.size >= 2) {
                    val path = Path()
                    for (i in eqCurveDb.indices) {
                        val x = (i.toFloat() / (eqCurveDb.size - 1)) * w
                        val y = (zeroY - (eqCurveDb[i] / 18f) * (h * 0.45f)).coerceIn(2f, h - 2f)
                        if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
                    }
                    drawPath(
                        path = path,
                        color = if (fxConfig.eqEnabled) StudioColors.CyanAccent else StudioColors.TextMuted,
                        style = Stroke(width = 2.5f)
                    )
                }

                // Draw band dots
                fxConfig.eqBands.forEachIndexed { idx, band ->
                    val normX = ((ln(band.freqHz.coerceIn(20f, 20000f) / 20f)) / ln(1000f)).coerceIn(0f, 1f)
                    val bx = normX * w
                    val by = (zeroY - (band.gainDb / 18f) * (h * 0.45f)).coerceIn(6f, h - 6f)
                    drawCircle(
                        color = if (idx == selectedBandIndex) StudioColors.AmberAccent else StudioColors.CyanAccent,
                        radius = if (idx == selectedBandIndex) 7f else 5f,
                        center = Offset(bx, by)
                    )
                }
            }

            Spacer(modifier = Modifier.height(6.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                bandNames.forEachIndexed { idx, name ->
                    FilterChip(
                        selected = selectedBandIndex == idx,
                        onClick = { selectedBandIndex = idx },
                        label = { Text(name, fontSize = 10.sp) },
                        modifier = Modifier.weight(1f)
                    )
                }
            }

            val band = fxConfig.eqBands.getOrNull(selectedBandIndex)
            if (band != null) {
                val updateBand: (EqBandConfig) -> Unit = { updated ->
                    val nextBands = fxConfig.eqBands.toMutableList()
                    nextBands[selectedBandIndex] = updated
                    onFxConfigChange(fxConfig.copy(eqBands = nextBands))
                }
                val logNorm = ((ln(band.freqHz.coerceIn(20f, 20000f) / 20f)) / ln(1000f)).coerceIn(0f, 1f)
                FxSlider(
                    label = "Freq: ${band.freqHz.toInt()} Hz",
                    value = logNorm,
                    range = 0f..1f,
                    onChange = { n ->
                        val hz = 20f * 1000f.pow(n)
                        updateBand(band.copy(freqHz = hz))
                    }
                )
                FxSlider(
                    label = "Gain: ${"%+.1f".format(band.gainDb)} dB",
                    value = band.gainDb,
                    range = -15f..15f,
                    onChange = { g -> updateBand(band.copy(gainDb = g)) }
                )
                FxSlider(
                    label = "Q: ${"%.2f".format(band.q)}",
                    value = band.q,
                    range = 0.3f..8.0f,
                    onChange = { q -> updateBand(band.copy(q = q)) }
                )
            }
        }

        // 2. Dynamics Suite: Noise Gate + Compressor (with GR meter) + Lookahead Limiter
        ModuleCard(
            title = "COMPRESSOR & LIVE GAIN REDUCTION",
            enabled = fxConfig.compressor.enabled,
            onToggle = { onFxConfigChange(fxConfig.copy(compressor = fxConfig.compressor.copy(enabled = it))) }
        ) {
            // Live GR Meter
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text("Gain Reduction", fontSize = 11.sp, color = StudioColors.TextSecondary)
                Text(
                    "-${"%.1f".format(compGainReductionDb)} dB",
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                    color = StudioColors.AmberAccent
                )
            }
            Canvas(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(8.dp)
                    .clip(RoundedCornerShape(4.dp))
                    .background(StudioColors.CanvasOled)
            ) {
                val frac = (compGainReductionDb / 24f).coerceIn(0f, 1f)
                if (frac > 0.005f) {
                    val barW = size.width * frac
                    drawRect(
                        color = StudioColors.AmberAccent,
                        topLeft = Offset(size.width - barW, 0f),
                        size = Size(barW, size.height)
                    )
                }
            }
            Spacer(modifier = Modifier.height(6.dp))
            FxSlider(
                label = "Threshold: ${"%.1f".format(fxConfig.compressor.thresholdDb)} dB",
                value = fxConfig.compressor.thresholdDb,
                range = -50f..0f,
                onChange = { onFxConfigChange(fxConfig.copy(compressor = fxConfig.compressor.copy(thresholdDb = it))) }
            )
            FxSlider(
                label = "Ratio: ${"%.1f".format(fxConfig.compressor.ratio)}:1",
                value = fxConfig.compressor.ratio,
                range = 1f..16f,
                onChange = { onFxConfigChange(fxConfig.copy(compressor = fxConfig.compressor.copy(ratio = it))) }
            )
            FxSlider(
                label = "Makeup Gain: ${"%+.1f".format(fxConfig.compressor.makeupDb)} dB",
                value = fxConfig.compressor.makeupDb,
                range = 0f..18f,
                onChange = { onFxConfigChange(fxConfig.copy(compressor = fxConfig.compressor.copy(makeupDb = it))) }
            )
        }

        // Gate & True-Peak Brickwall Limiter
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Box(modifier = Modifier.weight(1f)) {
                ModuleCard(
                    title = "NOISE GATE",
                    enabled = fxConfig.gate.enabled,
                    onToggle = { onFxConfigChange(fxConfig.copy(gate = fxConfig.gate.copy(enabled = it))) }
                ) {
                    FxSlider(
                        label = "Thresh ${"%.0f".format(fxConfig.gate.thresholdDb)}dB",
                        value = fxConfig.gate.thresholdDb,
                        range = -75f..-15f,
                        onChange = { onFxConfigChange(fxConfig.copy(gate = fxConfig.gate.copy(thresholdDb = it))) }
                    )
                }
            }
            Box(modifier = Modifier.weight(1f)) {
                ModuleCard(
                    title = "TP LIMITER",
                    enabled = fxConfig.limiter.enabled,
                    onToggle = { onFxConfigChange(fxConfig.copy(limiter = fxConfig.limiter.copy(enabled = it))) }
                ) {
                    FxSlider(
                        label = "Ceiling ${"%.1f".format(fxConfig.limiter.ceilingDb)}dBTP",
                        value = fxConfig.limiter.ceilingDb,
                        range = -6f..-0.1f,
                        onChange = { onFxConfigChange(fxConfig.copy(limiter = fxConfig.limiter.copy(ceilingDb = it))) }
                    )
                }
            }
        }

        // 3. Spectral Noise Reduction (STFT Overlap-Add)
        ModuleCard(
            title = "SPECTRAL NOISE REDUCTION (STFT)",
            enabled = fxConfig.nrEnabled,
            onToggle = { onFxConfigChange(fxConfig.copy(nrEnabled = it)) }
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                OutlinedButton(onClick = onCaptureNoiseProfile, modifier = Modifier.weight(1f)) {
                    Text(
                        text = if (fxConfig.nrHasProfile) "Recapture Profile" else "Capture Noise Profile",
                        fontSize = 11.sp,
                        color = StudioColors.CyanAccent
                    )
                }
                if (fxConfig.nrHasProfile) {
                    OutlinedButton(onClick = onClearNoiseProfile) {
                        Text("Clear", fontSize = 11.sp)
                    }
                }
            }
            FxSlider(
                label = "Attenuation: ${"%.1f".format(fxConfig.nrAttenuationDb)} dB",
                value = fxConfig.nrAttenuationDb,
                range = 0f..36f,
                onChange = { onFxConfigChange(fxConfig.copy(nrAttenuationDb = it)) }
            )
        }

        // 4. ITU-R BS.1770 / EBU R128 Integrated Loudness Analyzer
        Surface(
            color = StudioColors.SurfaceCard,
            shape = RoundedCornerShape(10.dp),
            border = BorderStroke(1.dp, StudioColors.SurfaceBorder)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 10.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Column {
                    Text("ITU-R BS.1770 / EBU R128", fontSize = 10.sp, color = StudioColors.TextSecondary)
                    Text(
                        text = "Integrated: ${"%.1f".format(integratedLufs)} LUFS  •  Peak: ${"%.1f".format(truePeakDb)} dBTP",
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        color = StudioColors.AmberAccent
                    )
                }
                OutlinedButton(onClick = onMeasureTimelineLufs) {
                    Text("Analyze", fontSize = 11.sp)
                }
            }
        }
    }
}

@Composable
private fun ModuleCard(
    title: String,
    enabled: Boolean,
    onToggle: (Boolean) -> Unit,
    content: @Composable () -> Unit
) {
    Surface(
        color = StudioColors.SurfaceCard,
        shape = RoundedCornerShape(10.dp),
        border = BorderStroke(
            1.dp,
            if (enabled) StudioColors.CyanAccent.copy(alpha = 0.45f) else StudioColors.SurfaceBorder
        )
    ) {
        Column(modifier = Modifier.padding(10.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = title,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    color = if (enabled) StudioColors.CyanAccent else StudioColors.TextSecondary
                )
                Switch(checked = enabled, onCheckedChange = onToggle)
            }
            content()
        }
    }
}

@Composable
private fun FxSlider(
    label: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    onChange: (Float) -> Unit
) {
    Column {
        Text(label, fontSize = 11.sp, color = StudioColors.TextSecondary, fontFamily = FontFamily.Monospace)
        Slider(
            value = value.coerceIn(range.start, range.endInclusive),
            onValueChange = onChange,
            valueRange = range,
            colors = SliderDefaults.colors(
                thumbColor = StudioColors.CyanAccent,
                activeTrackColor = StudioColors.CyanAccent
            )
        )
    }
}
