package com.sonance.audioeditor.audio

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import java.io.BufferedOutputStream
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

object MediaCodecDecoderBridge {

    data class DecodedPcmResult(
        val rawStereoF32File: File,
        val sampleRate: Int,
        val totalFrames: Long
    )

    /**
     * Decodes any Android MediaExtractor/MediaCodec-supported audio container (M4A, Opus/WebM,
     * AMR, 3GP, AAC-HE, etc.) into canonical interleaved stereo 32-bit little-endian float PCM
     * on disk so Rust can mmap it directly.
     */
    fun decodeToStereoF32File(inputPath: String, outputF32File: File): DecodedPcmResult {
        val extractor = MediaExtractor()
        extractor.setDataSource(inputPath)

        var audioTrackIndex = -1
        var inputFormat: MediaFormat? = null
        for (i in 0 until extractor.trackCount) {
            val fmt = extractor.getTrackFormat(i)
            val mime = fmt.getString(MediaFormat.KEY_MIME) ?: continue
            if (mime.startsWith("audio/")) {
                audioTrackIndex = i
                inputFormat = fmt
                break
            }
        }
        require(audioTrackIndex >= 0 && inputFormat != null) {
            "No audio track found in $inputPath"
        }

        extractor.selectTrack(audioTrackIndex)
        val mime = inputFormat.getString(MediaFormat.KEY_MIME)!!
        inputFormat.setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_FLOAT)

        val codec = MediaCodec.createDecoderByType(mime)
        codec.configure(inputFormat, null, null, 0)
        codec.start()

        var sampleRate = inputFormat.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        var channelCount = inputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        var pcmEncoding = AudioFormat.ENCODING_PCM_16BIT
        if (inputFormat.containsKey(MediaFormat.KEY_PCM_ENCODING)) {
            pcmEncoding = inputFormat.getInteger(MediaFormat.KEY_PCM_ENCODING)
        }

        var sawInputEos = false
        var sawOutputEos = false
        var totalFrames = 0L
        val bufferInfo = MediaCodec.BufferInfo()
        val scratchOut = ByteBuffer.allocate(256 * 1024).order(ByteOrder.LITTLE_ENDIAN)

        BufferedOutputStream(FileOutputStream(outputF32File), 128 * 1024).use { outStream ->
            while (!sawOutputEos) {
                if (!sawInputEos) {
                    val inIdx = codec.dequeueInputBuffer(10_000)
                    if (inIdx >= 0) {
                        val inBuf = codec.getInputBuffer(inIdx)!!
                        val sampleSize = extractor.readSampleData(inBuf, 0)
                        if (sampleSize < 0) {
                            codec.queueInputBuffer(inIdx, 0, 0, 0L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                            sawInputEos = true
                        } else {
                            val pts = extractor.sampleTime
                            codec.queueInputBuffer(inIdx, 0, sampleSize, pts, 0)
                            extractor.advance()
                        }
                    }
                }

                val outIdx = codec.dequeueOutputBuffer(bufferInfo, 10_000)
                when {
                    outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val outFmt = codec.outputFormat
                        if (outFmt.containsKey(MediaFormat.KEY_SAMPLE_RATE)) {
                            sampleRate = outFmt.getInteger(MediaFormat.KEY_SAMPLE_RATE)
                        }
                        if (outFmt.containsKey(MediaFormat.KEY_CHANNEL_COUNT)) {
                            channelCount = outFmt.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                        }
                        pcmEncoding = if (outFmt.containsKey(MediaFormat.KEY_PCM_ENCODING)) {
                            outFmt.getInteger(MediaFormat.KEY_PCM_ENCODING)
                        } else {
                            AudioFormat.ENCODING_PCM_16BIT
                        }
                    }
                    outIdx >= 0 -> {
                        val outBuf = codec.getOutputBuffer(outIdx)
                        if (outBuf != null && bufferInfo.size > 0) {
                            outBuf.position(bufferInfo.offset)
                            outBuf.limit(bufferInfo.offset + bufferInfo.size)
                            outBuf.order(ByteOrder.LITTLE_ENDIAN)

                            val frames = writeNormalizedStereoF32(
                                src = outBuf,
                                byteSize = bufferInfo.size,
                                channels = channelCount,
                                pcmEncoding = pcmEncoding,
                                scratch = scratchOut,
                                out = outStream
                            )
                            totalFrames += frames
                        }
                        codec.releaseOutputBuffer(outIdx, false)
                        if ((bufferInfo.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                            sawOutputEos = true
                        }
                    }
                }
            }
            outStream.flush()
        }

        codec.stop()
        codec.release()
        extractor.release()

        return DecodedPcmResult(
            rawStereoF32File = outputF32File,
            sampleRate = sampleRate,
            totalFrames = totalFrames
        )
    }

    private fun writeNormalizedStereoF32(
        src: ByteBuffer,
        byteSize: Int,
        channels: Int,
        pcmEncoding: Int,
        scratch: ByteBuffer,
        out: BufferedOutputStream
    ): Long {
        val ch = channels.coerceAtLeast(1)
        val isFloat = pcmEncoding == AudioFormat.ENCODING_PCM_FLOAT
        val bytesPerSample = if (isFloat) 4 else 2
        val frames = byteSize / (bytesPerSample * ch)
        if (frames <= 0) return 0L

        val neededBytes = frames * 8 // 2 channels * 4 bytes/f32
        val buf = if (scratch.capacity() >= neededBytes) {
            scratch.clear()
            scratch
        } else {
            ByteBuffer.allocate(neededBytes).order(ByteOrder.LITTLE_ENDIAN)
        }

        for (f in 0 until frames) {
            var left = 0f
            var right = 0f
            for (c in 0 until ch) {
                val sample = if (isFloat) {
                    src.float
                } else {
                    src.short.toFloat() / 32768.0f
                }
                if (c == 0) left = sample
                if (c == 1) right = sample
            }
            if (ch == 1) right = left
            buf.putFloat(left.coerceIn(-1.5f, 1.5f))
            buf.putFloat(right.coerceIn(-1.5f, 1.5f))
        }

        out.write(buf.array(), 0, neededBytes)
        return frames.toLong()
    }
}
