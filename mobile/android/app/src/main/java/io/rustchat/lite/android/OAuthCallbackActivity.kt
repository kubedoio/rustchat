package io.rustchat.lite.android

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit

internal object OAuthCallbackBus {
    private val queue = ArrayBlockingQueue<String>(16)
    fun offer(url: String): Boolean = queue.offer(url)
    fun take(timeoutSeconds: Long): String? = queue.poll(timeoutSeconds, TimeUnit.SECONDS)
    fun clear() { queue.clear() }
}

class OAuthCallbackActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    private fun handleIntent(intent: Intent?) {
        val d = intent?.dataString; val uri = intent?.data
        // exported=true is required for browser redirects; only mmauth://callback VIEW URIs are offered.
        if (intent?.action == Intent.ACTION_VIEW && d != null && d.length <= 8192 &&
            uri?.scheme?.equals("mmauth", ignoreCase = true) == true && uri.host == "callback") OAuthCallbackBus.offer(d)
        finish()
    }
}
