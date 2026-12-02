package com.sonance.audioeditor

import com.sonance.audioeditor.nativebridge.FastAudioBridge
import com.sonance.audioeditor.ui.components.formatTimecodeMs
import com.sonance.audioeditor.ui.components.samplesToMs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioModelsUnitTest {

    @Test
    fun timecodeFormattingMatchesSampleRate() {
        assertEquals(1500L, samplesToMs(72_000L, 48_000))
        assertEquals("00:01.50", formatTimecodeMs(1500L))
        assertEquals("02:05.09", formatTimecodeMs(125_090L))
    }

    @Test
    fun directBuffersHaveExpectedCapacitiesAndNativeByteOrder() {
        val wave = FastAudioBridge.allocateWaveformBuffer(1024)
        assertTrue(wave.isDirect)
        assertEquals(1024 * 12, wave.capacity())

        val tel = FastAudioBridge.allocateTelemetryBuffer()
        assertTrue(tel.isDirect)
        assertEquals(64, tel.capacity())
    }
}
