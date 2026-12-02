package com.sonance.audioeditor.audio

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import java.io.BufferedInputStream
import java.io.File
import java.io.FileInputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

object MediaCodecEncoderBridge {

    /**
     * Encodes a canonical interleaved stereo 32-bit little-endian float PCM file
     * into an AAC-LC M4A container via hardware/platform MediaCodec + MediaMuxer.
     */
    fun encodeStereoF32ToM4a(
        rawStereoF32File: File,
        sampleRate: Int,
        bitrateBps: Int,
        outputM4aFile: File,
        onProgress: (Float) -> Unit,
        isCancelled: () -> Boolean
    ) {
        val totalBytes = rawStereoF32File.length().coerceAtLeast(1L)
        val totalFrames = totalBytes / 8L

        val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, sampleRate, 2).apply {
            setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 32 * 1024)
        }

        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        codec.start()

        val muxer = MediaMuxer(outputM4aFile.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        var trackIndex = -1
        var muxerStarted = false

        val bufferInfo = MediaCodec.BufferInfo()
        val f32ChunkBytes = ByteArray(4096 * 8) // 4096 stereo f32 frames
        val f32Wrap = ByteBuffer.wrap(f32ChunkBytes).order(ByteOrder.LITTLE_ENDIAN)

        var framesRead = 0L
        var inputDone = false
        var outputDone = false

        try {
            BufferedInputStream(FileInputStream(rawStereoF32File), 128 * 1024).use { input ->
                while (!outputDone) {
                    if (isCancelled()) {
                        throw InterruptedException("Export cancelled")
                    }

                    if (!inputDone) {
                        val inIdx = codec.dequeueInputBuffer(10_000)
                        if (inIdx >= 0) {
                            val inBuf = codec.getInputBuffer(inIdx)!!
                            inBuf.clear()
                            inBuf.order(ByteOrder.LITTLE_ENDIAN)

                            val maxFramesForCodec = (inBuf.capacity() / 4).coerceAtMost(4096)
                            val maxReadBytes = maxFramesForCodec * 8
                            var bytesRead = 0
                            while (bytesRead < maxReadBytes) {
                                val r = input.read(f32ChunkBytes, bytesRead, maxReadBytes - bytesRead)
                                if (r <= 0) break
                                bytesRead += r
                            }

                            val frames = bytesRead / 8
                            if (frames <= 0) {
                                val ptsUs = (framesRead * 1_000_000L) / sampleRate.toLong()
                                codec.queueInputBuffer(
                                    inIdx,
                                    0,
                                    0,
                                    ptsUs,
                                    MediaCodec.BUFFER_FLAG_END_OF_STREAM
                                )
                                inputDone = true
                            } else {
                                f32Wrap.position(0)
                                f32Wrap.limit(frames * 8)
                                for (i in 0 until frames * 2) {
                                    val s = (f32Wrap.float.coerceIn(-1.0f, 1.0f) * 32767.0f).toInt().toShort()
                                    inBuf.putShort(s)
                                }
                                val ptsUs = (framesRead * 1_000_000L) / sampleRate.toLong()
                                codec.queueInputBuffer(inIdx, 0, frames * 4, ptsUs, 0)
                                framesRead += frames.toLong()
                                onProgress((framesRead.toFloat() / totalFrames.coerceAtLeast(1L)).coerceIn(0f, 0.99f))
                            }
                        }
                    }

                    val outIdx = codec.dequeueOutputBuffer(bufferInfo, 10_000)
                    when {
                        outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            check(!muxerStarted) { "Output format changed twice" }
                            trackIndex = muxer.addTrack(codec.outputFormat)
                            muxer.start()
                            muxerStarted = true
                        }
                        outIdx >= 0 -> {
                            val encoded = codec.getOutputBuffer(outIdx)
                            if ((bufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                bufferInfo.size = 0
                            }
                            if (bufferInfo.size > 0 && encoded != null && muxerStarted) {
                                encoded.position(bufferInfo.offset)
                                encoded.limit(bufferInfo.offset + bufferInfo.size)
                                muxer.writeSampleData(trackIndex, encoded, bufferInfo)
                            }
                            codec.releaseOutputBuffer(outIdx, false)
                            if ((bufferInfo.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                                outputDone = true
                            }
                        }
                    }
                }
            }
            onProgress(1f)
        } finally {
            runCatching { codec.stop() }
            runCatching { codec.release() }
            if (muxerStarted) {
                runCatching { muxer.stop() }
            }
            runCatching { muxer.release() }
        }
    }
}
