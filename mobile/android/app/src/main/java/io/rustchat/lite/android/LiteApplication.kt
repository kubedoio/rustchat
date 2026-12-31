package io.rustchat.lite.android

import android.app.Application
import android.os.SystemClock
import android.util.Log
import java.util.UUID

internal const val LITE_LOG_TAG = "RustChatLite"

internal object LiteStartupMarkers {
    @Volatile
    private var launchId: String? = null

    @Volatile
    private var processStartNs: Long = 0

    @Volatile
    private var firstInteractiveEmitted = false

    fun coldStart() {
        val startedAtNs = SystemClock.elapsedRealtimeNanos()
        val id = UUID.randomUUID().toString()
        launchId = id
        processStartNs = startedAtNs
        firstInteractiveEmitted = false
        emit("LITE_COLD_START_BEGIN", id, startedAtNs)
    }

    @Synchronized
    fun firstInteractive() {
        if (firstInteractiveEmitted) return
        val startedAtNs = processStartNs
        if (startedAtNs == 0L) return
        val id = launchId ?: return
        firstInteractiveEmitted = true
        emit("LITE_FIRST_INTERACTIVE", id, SystemClock.elapsedRealtimeNanos())
    }

    private fun emit(marker: String, launchId: String, monotonicNs: Long) {
        Log.i(
            LITE_LOG_TAG,
            "$marker launch_id=$launchId monotonic_ns=$monotonicNs",
        )
    }
}

class LiteApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        LiteStartupMarkers.coldStart()
        runCatching { ensurePushNotificationChannel(this) }
    }
}
