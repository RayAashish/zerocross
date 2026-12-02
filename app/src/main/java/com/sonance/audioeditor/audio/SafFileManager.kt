package com.sonance.audioeditor.audio

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.io.FileOutputStream

object SafFileManager {

    data class StagedInputFile(
        val file: File,
        val displayName: String,
        val extension: String
    )

    fun stageUriToCache(context: Context, uri: Uri): StagedInputFile {
        val displayName = resolveDisplayName(context, uri)
        val ext = displayName.substringAfterLast('.', "audio").lowercase()
        val importDir = File(context.cacheDir, "imports").apply { mkdirs() }
        val safeName = "src_${System.currentTimeMillis()}_${displayName.replace(Regex("[^a-zA-Z0-9._-]"), "_")}"
        val target = File(importDir, safeName)

        context.contentResolver.openInputStream(uri)?.use { input ->
            FileOutputStream(target).use { output ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val read = input.read(buf)
                    if (read <= 0) break
                    output.write(buf, 0, read)
                }
                output.flush()
            }
        } ?: throw IllegalStateException("Unable to open SAF input stream for $uri")

        return StagedInputFile(file = target, displayName = displayName, extension = ext)
    }

    fun copyFileToUri(context: Context, sourceFile: File, destUri: Uri) {
        context.contentResolver.openOutputStream(destUri)?.use { output ->
            sourceFile.inputStream().use { input ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val read = input.read(buf)
                    if (read <= 0) break
                    output.write(buf, 0, read)
                }
                output.flush()
            }
        } ?: throw IllegalStateException("Unable to open SAF output stream for $destUri")
    }

    fun ensureModelAssetExtracted(context: Context): String? {
        return try {
            val modelsDir = File(context.filesDir, "models").apply { mkdirs() }
            val outFile = File(modelsDir, "silero_vad.onnx")
            if (!outFile.exists() || outFile.length() == 0L) {
                context.assets.open("models/silero_vad.onnx").use { input ->
                    FileOutputStream(outFile).use { output ->
                        input.copyTo(output)
                    }
                }
            }
            outFile.absolutePath
        } catch (_: Exception) {
            null
        }
    }

    private fun resolveDisplayName(context: Context, uri: Uri): String {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) {
                    val name = cursor.getString(idx)
                    if (!name.isNullOrBlank()) return name
                }
            }
        }
        return uri.lastPathSegment?.substringAfterLast('/') ?: "audio_import.wav"
    }
}
