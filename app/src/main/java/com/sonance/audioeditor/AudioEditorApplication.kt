package com.sonance.audioeditor

import android.app.Application

class AudioEditorApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        System.loadLibrary("audio_core")
    }
}
