package io.rustchat.lite.android

import android.app.Application
import android.os.SystemClock
import android.util.Log
import java.util.Locale
import java.util.UUID

internal const val LITE_LOG_TAG = "RustChatLite"

internal object LiteStartupMarkers {
    @Volatile
    var launchId: String? = null
        private set

    @Volatile
    private var firstInteractiveEmitted = false

    fun coldStart() {
        val id = UUID.randomUUID().toString()
        launchId = id
        firstInteractiveEmitted = false
        emit("LITE_COLD_START_BEGIN", id)
    }

    @Synchronized
    fun firstInteractive() {
        if (firstInteractiveEmitted) return
        val id = launchId ?: return
        firstInteractiveEmitted = true
        emit("LITE_FIRST_INTERACTIVE", id)
    }

    private fun emit(marker: String, id: String) {
        val uptime = SystemClock.elapsedRealtimeNanos() / 1_000_000_000.0
        Log.i(LITE_LOG_TAG, "$marker launch_id=$id uptime_s=${String.format(Locale.ROOT, "%.9f", uptime)}")
    }
}

class LiteApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        LiteStartupMarkers.coldStart()
    }
}
