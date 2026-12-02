package com.sonance.audioeditor.ui.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.sonance.audioeditor.nativebridge.FastAudioBridge
import com.sonance.audioeditor.ui.theme.StudioColors
import uniffi.audio_core.ClipSegment
import uniffi.audio_core.CutRegion
import kotlin.math.abs
import kotlin.math.roundToLong

private const val MAX_WAVEFORM_COLS = 2048

@Composable
fun WaveformCanvas(
    engineId: Long,
    edlVersion: Long,
    totalSamples: Long,
    sampleRate: Int,
    viewportStartSample: Long,
    viewportEndSample: Long,
    playheadSample: Long,
    clips: List<ClipSegment>,
    selectedClipId: Long?,
    cutRegions: List<CutRegion>,
    selectedCutId: Long?,
    showAutoCutOverlays: Boolean,
    pauseCompressionActive: Boolean,
    onViewportChanged: (Long, Long) -> Unit,
    onSeekSample: (Long) -> Unit,
    onSelectClip: (Long) -> Unit,
    onCutRegionTap: (Long) -> Unit,
    onCutRegionDragBounds: (Long, Long, Long) -> Unit,
    modifier: Modifier = Modifier
) {
    // Pre-allocated DirectByteBuffer + Path instances (zero allocations in DrawScope)
    val directBuf = remember { FastAudioBridge.allocateWaveformBuffer(MAX_WAVEFORM_COLS) }
    val floatView = remember(directBuf) { directBuf.asFloatBuffer() }
    val peakStrokePath = remember { Path() }
    val rmsFillPath = remember { Path() }
    val fadeEnvPath = remember { Path() }
    val textMeasurer = rememberTextMeasurer()

    val currentStart by rememberUpdatedState(viewportStartSample)
    val currentEnd by rememberUpdatedState(viewportEndSample)
    val currentTotal by rememberUpdatedState(totalSamples)
    val currentCuts by rememberUpdatedState(cutRegions)
    val currentClips by rememberUpdatedState(clips)
    val currentShowCuts by rememberUpdatedState(showAutoCutOverlays)
    val currentSelectedCut by rememberUpdatedState(selectedCutId)

    val dashEffect = remember { PathEffect.dashPathEffect(floatArrayOf(8f, 6f), 0f) }

    Box(
        modifier = modifier
            .fillMaxWidth()
            .height(230.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(StudioColors.CanvasOled)
            .pointerInput(totalSamples) {
                awaitEachGesture {
                    val firstDown = awaitFirstDown(requireUnconsumed = false)
                    val downPos = firstDown.position
                    val widthPx = size.width.toFloat().coerceAtLeast(1f)
                    val span0 = (currentEnd - currentStart).coerceAtLeast(64L)
                    val downSample = currentStart + ((downPos.x / widthPx) * span0).roundToLong()

                    // Check if user grabbed a selected cut region boundary handle
                    var draggingHandle: Pair<Long, Boolean>? = null // (cutId, isStartHandle)
                    if (currentShowCuts && currentSelectedCut != null) {
                        val selCut = currentCuts.firstOrNull { it.id.toLong() == currentSelectedCut }
                        if (selCut != null) {
                            val startX = ((selCut.startSample.toLong() - currentStart).toFloat() / span0) * widthPx
                            val endX = ((selCut.endSample.toLong() - currentStart).toFloat() / span0) * widthPx
                            if (abs(downPos.x - startX) < 34f) {
                                draggingHandle = selCut.id.toLong() to true
                            } else if (abs(downPos.x - endX) < 34f) {
                                draggingHandle = selCut.id.toLong() to false
                            }
                        }
                    }

                    var totalDragPx = 0f
                    var wasPinch = false
                    var lastSingleX = downPos.x

                    do {
                        val event = awaitPointerEvent()
                        val pressedCount = event.changes.count { it.pressed }
                        if (pressedCount >= 2) {
                            wasPinch = true
                            val zoom = event.calculateZoom()
                            val pan = event.calculatePan()
                            val centroid = event.calculateCentroid(useCurrent = true)

                            val s0 = currentStart
                            val e0 = currentEnd
                            val curSpan = (e0 - s0).coerceAtLeast(128L).toDouble()
                            val maxSpan = currentTotal.coerceAtLeast(1024L).toDouble()
                            val newSpan = (curSpan / zoom.coerceIn(0.5f, 2.0f)).coerceIn(256.0, maxSpan)

                            val frac = (centroid.x / widthPx).coerceIn(0f, 1f).toDouble()
                            val anchorSample = s0 + curSpan * frac
                            val panSamples = -(pan.x / widthPx) * newSpan

                            var ns = (anchorSample - newSpan * frac + panSamples).roundToLong()
                            var ne = (ns + newSpan.roundToLong()).coerceAtLeast(ns + 256L)
                            if (ns < 0L) {
                                ne -= ns
                                ns = 0L
                            }
                            if (ne > currentTotal && currentTotal > 0L) {
                                val over = ne - currentTotal
                                ns = (ns - over).coerceAtLeast(0L)
                                ne = currentTotal
                            }
                            onViewportChanged(ns, ne)
                            event.changes.forEach { if (it.positionChanged()) it.consume() }
                        } else if (pressedCount == 1) {
                            val change = event.changes.first()
                            val dx = change.position.x - lastSingleX
                            lastSingleX = change.position.x
                            totalDragPx += abs(dx)

                            if (draggingHandle != null && abs(dx) > 0.5f) {
                                val (cutId, isStart) = draggingHandle
                                val cut = currentCuts.firstOrNull { it.id.toLong() == cutId }
                                if (cut != null) {
                                    val s0 = currentStart
                                    val curSpan = (currentEnd - s0).coerceAtLeast(128L)
                                    val pointerSample = (s0 + ((change.position.x / widthPx) * curSpan).roundToLong())
                                        .coerceIn(0L, currentTotal)
                                    val cStart = cut.startSample.toLong()
                                    val cEnd = cut.endSample.toLong()
                                    if (isStart) {
                                        val ns = pointerSample.coerceAtMost(cEnd - 480L)
                                        onCutRegionDragBounds(cutId, ns, cEnd)
                                    } else {
                                        val ne = pointerSample.coerceAtLeast(cStart + 480L)
                                        onCutRegionDragBounds(cutId, cStart, ne)
                                    }
                                }
                                change.consume()
                            } else if (!wasPinch && abs(dx) > 1.5f) {
                                val s0 = currentStart
                                val e0 = currentEnd
                                val curSpan = (e0 - s0).coerceAtLeast(128L)
                                val deltaSamples = (-(dx / widthPx) * curSpan).roundToLong()
                                var ns = (s0 + deltaSamples).coerceAtLeast(0L)
                                var ne = ns + curSpan
                                if (ne > currentTotal && currentTotal > 0L) {
                                    ne = currentTotal
                                    ns = (ne - curSpan).coerceAtLeast(0L)
                                }
                                onViewportChanged(ns, ne)
                                change.consume()
                            }
                        }
                    } while (event.changes.any { it.pressed })

                    // Simple tap: toggle Auto-Cut zone if tapped, select clip & seek playhead
                    if (!wasPinch && totalDragPx < 10f && draggingHandle == null && currentTotal > 0L) {
                        val tappedSample = downSample.coerceIn(0L, currentTotal)
                        if (currentShowCuts) {
                            val hitCut = currentCuts.firstOrNull {
                                tappedSample in it.startSample.toLong()..it.endSample.toLong()
                            }
                            if (hitCut != null) {
                                onCutRegionTap(hitCut.id.toLong())
                                return@awaitEachGesture
                            }
                        }
                        val hitClip = currentClips.firstOrNull {
                            val start = it.timelinePosSample.toLong()
                            val end = start + (it.sourceEndSample.toLong() - it.sourceStartSample.toLong())
                            tappedSample in start..end
                        }
                        if (hitClip != null) {
                            onSelectClip(hitClip.id.toLong())
                        }
                        onSeekSample(tappedSample)
                    }
                }
            }
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val w = size.width
            val h = size.height
            if (w <= 2f || h <= 2f) return@Canvas

            val rulerH = 22.dp.toPx()
            val waveTop = rulerH + 4f
            val waveHeight = (h - waveTop - 6f).coerceAtLeast(20f)
            val centerY = waveTop + waveHeight * 0.5f
            val halfAmp = waveHeight * 0.46f

            // Background ruler bar
            drawRect(
                color = StudioColors.SurfaceElevated,
                topLeft = Offset.Zero,
                size = Size(w, rulerH)
            )
            // Center zero line
            drawLine(
                color = StudioColors.SurfaceBorder,
                start = Offset(0f, centerY),
                end = Offset(w, centerY),
                strokeWidth = 1f
            )

            // Reference edlVersion so Compose triggers Canvas redraw on EDL mutation
            val _ver = edlVersion
            val vStart = viewportStartSample
            val vEnd = viewportEndSample.coerceAtLeast(vStart + 1L)
            val vSpan = (vEnd - vStart).toFloat()

            // Time ruler ticks
            if (sampleRate > 0) {
                val totalSec = vSpan / sampleRate.toFloat()
                val stepSec = when {
                    totalSec > 1800f -> 300f
                    totalSec > 600f -> 60f
                    totalSec > 120f -> 15f
                    totalSec > 30f -> 5f
                    totalSec > 8f -> 1f
                    totalSec > 2f -> 0.5f
                    else -> 0.1f
                }
                val startSec = vStart.toFloat() / sampleRate.toFloat()
                var tickSec = (kotlin.math.floor(startSec / stepSec) + 1f) * stepSec
                while (tickSec * sampleRate.toFloat() < vEnd.toFloat()) {
                    val tx = ((tickSec * sampleRate.toFloat() - vStart) / vSpan) * w
                    if (tx in 4f..(w - 28f)) {
                        drawLine(
                            color = StudioColors.SurfaceBorder,
                            start = Offset(tx, rulerH - 6f),
                            end = Offset(tx, h),
                            strokeWidth = 1f
                        )
                        val label = formatRulerSeconds(tickSec)
                        drawText(
                            textMeasurer = textMeasurer,
                            text = label,
                            topLeft = Offset(tx + 3f, 3f),
                            style = TextStyle(
                                color = StudioColors.TextSecondary,
                                fontSize = 9.sp,
                                fontFamily = FontFamily.Monospace
                            )
                        )
                    }
                    tickSec += stepSec
                }
            }

            // Clip region backgrounds & fade curves
            for (clip in clips) {
                val cStart = clip.timelinePosSample.toLong()
                val cDur = (clip.sourceEndSample.toLong() - clip.sourceStartSample.toLong()).coerceAtLeast(0L)
                val cEnd = cStart + cDur
                if (cEnd <= vStart || cStart >= vEnd) continue

                val x0 = (((cStart - vStart).toFloat() / vSpan) * w).coerceIn(0f, w)
                val x1 = (((cEnd - vStart).toFloat() / vSpan) * w).coerceIn(0f, w)
                val isSelected = clip.id.toLong() == selectedClipId
                drawRect(
                    color = when {
                        clip.muted -> Color(0x28FF3D5A)
                        isSelected -> Color(0x1600E5FF)
                        else -> Color(0x0DFFFFFF)
                    },
                    topLeft = Offset(x0, waveTop),
                    size = Size((x1 - x0).coerceAtLeast(1f), waveHeight)
                )
                drawLine(
                    color = if (isSelected) StudioColors.CyanAccent.copy(alpha = 0.7f) else StudioColors.SurfaceBorder,
                    start = Offset(x0, waveTop),
                    end = Offset(x0, h),
                    strokeWidth = if (isSelected) 2f else 1f
                )

                // Fade In / Out visual overlays
                val fadeInLen = clip.fadeInSamples.toLong()
                if (fadeInLen > 0L) {
                    val fx1 = (((cStart + fadeInLen - vStart).toFloat() / vSpan) * w).coerceIn(x0, x1)
                    fadeEnvPath.reset()
                    fadeEnvPath.moveTo(x0, waveTop)
                    fadeEnvPath.lineTo(fx1, waveTop)
                    fadeEnvPath.lineTo(x0, centerY)
                    fadeEnvPath.close()
                    drawPath(fadeEnvPath, color = Color(0x26FFB300))
                }
                val fadeOutLen = clip.fadeOutSamples.toLong()
                if (fadeOutLen > 0L) {
                    val fx0 = (((cEnd - fadeOutLen - vStart).toFloat() / vSpan) * w).coerceIn(x0, x1)
                    fadeEnvPath.reset()
                    fadeEnvPath.moveTo(fx0, waveTop)
                    fadeEnvPath.lineTo(x1, waveTop)
                    fadeEnvPath.lineTo(x1, centerY)
                    fadeEnvPath.close()
                    drawPath(fadeEnvPath, color = Color(0x26FFB300))
                }
            }

            // Query zero-copy waveform viewport via DirectByteBuffer
            val reqCols = w.toInt().coerceIn(8, MAX_WAVEFORM_COLS)
            if (engineId > 0L && totalSamples > 0L) {
                directBuf.clear()
                val cols = FastAudioBridge.nativeFillWaveformViewport(
                    engineId = engineId,
                    startSample = vStart,
                    endSample = vEnd,
                    pixelWidth = reqCols,
                    outBuffer = directBuf
                )
                if (cols > 0) {
                    val colW = w / cols.toFloat()
                    peakStrokePath.reset()
                    rmsFillPath.reset()

                    for (c in 0 until cols) {
                        val base = c * 3
                        val minV = floatView.get(base).coerceIn(-1f, 1f)
                        val maxV = floatView.get(base + 1).coerceIn(-1f, 1f)
                        val rmsV = floatView.get(base + 2).coerceIn(0f, 1f)
                        val x = (c + 0.5f) * colW

                        val yTop = centerY - maxV * halfAmp
                        val yBot = centerY - minV * halfAmp
                        drawLine(
                            color = StudioColors.CyanAccent.copy(alpha = 0.42f),
                            start = Offset(x, yTop),
                            end = Offset(x, yBot),
                            strokeWidth = colW.coerceAtLeast(1.2f)
                        )

                        val rTop = centerY - rmsV * halfAmp
                        val rBot = centerY + rmsV * halfAmp
                        drawLine(
                            color = StudioColors.CyanAccent,
                            start = Offset(x, rTop),
                            end = Offset(x, rBot),
                            strokeWidth = colW.coerceAtLeast(1.0f)
                        )
                    }
                }
            }

            // Explicit Auto-Cutter Cut Zone Overlays (with diagonal hatch + boundary handles)
            if (showAutoCutOverlays) {
                for (region in cutRegions) {
                    val rStart = region.startSample.toLong()
                    val rEnd = region.endSample.toLong()
                    if (rEnd <= vStart || rStart >= vEnd) continue
                    val rx0 = (((rStart - vStart).toFloat() / vSpan) * w).coerceIn(0f, w)
                    val rx1 = (((rEnd - vStart).toFloat() / vSpan) * w).coerceIn(0f, w)
                    val rw = (rx1 - rx0).coerceAtLeast(2f)

                    val fillColor = when {
                        region.excludedKeep -> StudioColors.EmeraldKeep.copy(alpha = 0.16f)
                        pauseCompressionActive -> StudioColors.AmberOverlay
                        else -> StudioColors.CrimsonOverlay
                    }
                    val borderColor = when {
                        region.excludedKeep -> StudioColors.EmeraldKeep
                        pauseCompressionActive -> StudioColors.AmberAccent
                        else -> StudioColors.CrimsonCut
                    }

                    drawRect(
                        color = fillColor,
                        topLeft = Offset(rx0, waveTop),
                        size = Size(rw, waveHeight)
                    )

                    // Diagonal hatch lines clipped cleanly inside region
                    clipRect(left = rx0, top = waveTop, right = rx0 + rw, bottom = h) {
                        var hx = rx0 - waveHeight
                        while (hx < rx0 + rw + waveHeight) {
                            drawLine(
                                color = borderColor.copy(alpha = 0.35f),
                                start = Offset(hx, h),
                                end = Offset(hx + waveHeight, waveTop),
                                strokeWidth = 1.5f
                            )
                            hx += 14f
                        }
                    }

                    // Boundary dashed / solid edges + grab handles when selected
                    val isSel = region.id.toLong() == selectedCutId
                    drawLine(
                        color = borderColor,
                        start = Offset(rx0, waveTop),
                        end = Offset(rx0, h),
                        strokeWidth = if (isSel) 3f else 1.5f,
                        pathEffect = if (isSel) null else dashEffect
                    )
                    drawLine(
                        color = borderColor,
                        start = Offset(rx0 + rw, waveTop),
                        end = Offset(rx0 + rw, h),
                        strokeWidth = if (isSel) 3f else 1.5f,
                        pathEffect = if (isSel) null else dashEffect
                    )
                    if (isSel) {
                        drawCircle(color = borderColor, radius = 6.dp.toPx(), center = Offset(rx0, waveTop + 10.dp.toPx()))
                        drawCircle(color = borderColor, radius = 6.dp.toPx(), center = Offset(rx0 + rw, h - 10.dp.toPx()))
                    }
                }
            }

            // Playhead cursor
            if (playheadSample in vStart..vEnd) {
                val px = (((playheadSample - vStart).toFloat() / vSpan) * w).coerceIn(0f, w)
                drawLine(
                    color = StudioColors.AmberAccent,
                    start = Offset(px, 0f),
                    end = Offset(px, h),
                    strokeWidth = 2.5f
                )
                drawRect(
                    color = StudioColors.AmberAccent,
                    topLeft = Offset(px - 5f, 0f),
                    size = Size(10f, 10f)
                )
            }

            // Outer border
            drawRect(
                color = StudioColors.SurfaceBorder,
                topLeft = Offset.Zero,
                size = size,
                style = Stroke(width = 1.5f)
            )
            // Silence unused warning
            if (_ver < 0) Unit
        }
    }
}

private fun formatRulerSeconds(sec: Float): String {
    val totalMs = (sec * 1000f).roundToLong().coerceAtLeast(0L)
    val s = (totalMs / 1000L) % 60L
    val m = (totalMs / 60_000L)
    val tenths = (totalMs % 1000L) / 100L
    return if (m > 0) {
        "%d:%02d".format(m, s)
    } else if (sec < 10f && tenths > 0) {
        "%d.%ds".format(s, tenths)
    } else {
        "%ds".format(s)
    }
}
