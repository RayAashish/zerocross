package com.sonance.audioeditor.nativebridge

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Zero-copy DirectByteBuffer JNI bridge for 60/120fps waveform rendering and
 * real-time metering telemetry without per-frame JNI array allocations.
 */
object FastAudioBridge {
    const val WAVEFORM_STRIDE_BYTES = 12 // min (f32) + max (f32) + rms (f32)
    const val TELEMETRY_BUFFER_BYTES = 64

    fun allocateWaveformBuffer(maxColumns: Int = 4096): ByteBuffer =
        ByteBuffer.allocateDirect(maxColumns * WAVEFORM_STRIDE_BYTES)
            .order(ByteOrder.nativeOrder())

    fun allocateTelemetryBuffer(): ByteBuffer =
        ByteBuffer.allocateDirect(TELEMETRY_BUFFER_BYTES)
            .order(ByteOrder.nativeOrder())

    external fun nativeFillWaveformViewport(
        engineId: Long,
        startSample: Long,
        endSample: Long,
        pixelWidth: Int,
        outBuffer: ByteBuffer
    ): Int

    external fun nativeFillTelemetry(
        engineId: Long,
        outBuffer: ByteBuffer
    ): Boolean
}
