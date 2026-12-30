package io.rustchat.lite.android

import java.io.Closeable
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import okhttp3.CookieJar
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiSyncBatch
import uniffi.rustchat_lite_ffi.FfiSyncEngine
import uniffi.rustchat_lite_ffi.WsEventRecord
import uniffi.rustchat_lite_ffi.canonicalServerOrigin

// Foreground-only OkHttp bridge around FfiSyncEngine. Engine mutations and callbacks serialize under [lock];
// lock order is [lock] then [cbLock], and callbacks re-check [closed] so close/pause cannot be overtaken.
internal class ForegroundWsSync(
    origin: String,
    private val tokenProvider: () -> String?,
    val engine: FfiSyncEngine,
    private val callbacks: Callbacks,
    private val snapshotLoader: () -> Unit,
    allowInsecureLocal: Boolean = false,
    private val wsClient: OkHttpClient = defaultWsClient(),
) : Closeable {
    internal interface Callbacks {
        fun onEvents(events: List<WsEventRecord>) {}
        fun onAuthRequired() {}
        fun onPhaseChanged(phase: String) {}
    }

    private val lock = Any(); private val cbLock = Any(); private val wsBase: String
    private val executor = Executors.newSingleThreadExecutor()
    private val scheduler: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor()
    private var pendingFuture: ScheduledFuture<*>? = null; private var currentSocket: WebSocket? = null
    private var socketEpoch = 0L; private var snapshotGen = 0L; private var closed = false
    private var authNotified = false; private var lastPhase: String = engine.phase()

    init {
        val canonical = canonicalServerOrigin(origin, allowInsecureLocal)
        wsBase = when {
            canonical.startsWith("https://") -> "wss://" + canonical.removePrefix("https://")
            canonical.startsWith("http://") -> "ws://" + canonical.removePrefix("http://")
            else -> throw IllegalArgumentException("unsupported origin")
        }
    }
    fun startForeground() = runEngine { engine.start() }
    fun retryNow() = runEngine { engine.retryNow() }
    fun stop() = runEngine { engine.stop() }
    fun setForeground(foreground: Boolean) {
        if (!foreground) synchronized(lock) { cancelTimerLocked() }
        runEngine { engine.setForeground(foreground) }
    }
    override fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
            try { engine.stop() } catch (_: Exception) { }
            cancelTimerLocked(); closeSocketLocked()
        }
        wsClient.dispatcher.cancelAll(); wsClient.connectionPool.evictAll()
        wsClient.dispatcher.executorService.shutdown(); executor.shutdownNow(); scheduler.shutdownNow()
    }
    private fun isCurrent(webSocket: WebSocket, epoch: Long): Boolean = synchronized(lock) { !closed && epoch == socketEpoch && currentSocket === webSocket }
    private fun runEngine(webSocket: WebSocket? = null, epoch: Long = 0L, clearSocket: Boolean = false, block: () -> FfiSyncBatch) {
        synchronized(lock) {
            if (closed || (webSocket != null && (epoch != socketEpoch || currentSocket !== webSocket))) return
            if (clearSocket) { currentSocket = null; snapshotGen++ }
            val events = ArrayList<WsEventRecord>(); var phase: String? = null; var auth = false
            val queue = ArrayDeque<FfiSyncBatch>()
            try { queue.add(block()) } catch (_: FfiException) { return }
            while (queue.isNotEmpty()) {
                val batch = queue.removeFirst()
                events.addAll(batch.events)
                if (batch.effects.any { it.kind == "auth_required" } && !authNotified) { authNotified = true; auth = true }
                for (e in batch.effects) when (e.kind) {
                    "connect" -> openSocketLocked()?.let { queue.add(it) }
                    "disconnect", "auth_required" -> { cancelTimerLocked(); closeSocketLocked(); if (engine.snapshotInFlight()) engine.onClosed(1000) }
                    "schedule_reconnect" -> {
                        cancelTimerLocked(); val timerEpoch = e.epoch ?: continue
                        pendingFuture = scheduler.schedule({ runEngine { engine.onReconnectTimer(timerEpoch) } }, (e.delayMs ?: 500L).coerceAtLeast(0L), TimeUnit.MILLISECONDS)
                    }
                    "refresh_snapshot" -> {
                        val snap = ++snapshotGen
                        executor.execute {
                            try { snapshotLoader() } catch (_: Exception) { }
                            if (synchronized(lock) { !closed && snapshotGen == snap }) runEngine { engine.onSnapshotComplete() }
                        }
                    }
                }
            }
            val p = engine.phase()
            if (p != lastPhase) { lastPhase = p; phase = p }
            synchronized(cbLock) {
                if (!closed && events.isNotEmpty()) callbacks.onEvents(events); phase?.let { if (!closed) callbacks.onPhaseChanged(it) }
                if (!closed && auth) callbacks.onAuthRequired()
            }
        }
    }
    private fun openSocketLocked(): FfiSyncBatch? {
        socketEpoch++; closeSocketRefLocked()
        val token = tokenProvider()
        if (token.isNullOrBlank()) { closeSocketLocked(); return engine.onUnauthorized() }
        val myEpoch = socketEpoch
        val req = Request.Builder().url(wsBase + engine.connectPath())
            .header("Authorization", "Bearer $token").header("User-Agent", "RustChatLite/1").build()
        currentSocket = wsClient.newWebSocket(req, object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                if (text.length <= MAX_FRAME_CHARS) runEngine(webSocket, myEpoch) { engine.onWsFrame(text.toByteArray(Charsets.UTF_8)) }
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { if (isCurrent(webSocket, myEpoch)) webSocket.close(code, reason) }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                runEngine(webSocket, myEpoch, clearSocket = true) { engine.onClosed(code.toLong()) }
            }
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                if (response?.code == 401) runEngine(webSocket, myEpoch, clearSocket = true) { engine.onUnauthorized() }
                else runEngine(webSocket, myEpoch, clearSocket = true) { engine.onAbnormalDisconnect() }
            }
        })
        return null
    }
    private fun cancelTimerLocked() { pendingFuture?.cancel(false); pendingFuture = null }
    private fun closeSocketLocked() { socketEpoch++; snapshotGen++; closeSocketRefLocked() }
    private fun closeSocketRefLocked() { val ws = currentSocket; currentSocket = null; ws?.close(1000, "closed") }
    companion object {
        private const val MAX_FRAME_CHARS = 4 * 1024 * 1024
        internal fun defaultWsClient(): OkHttpClient = OkHttpClient.Builder()
            .connectTimeout(10, TimeUnit.SECONDS).readTimeout(0, TimeUnit.SECONDS)
            .pingInterval(20, TimeUnit.SECONDS).followRedirects(false).followSslRedirects(false)
            .cookieJar(CookieJar.NO_COOKIES).retryOnConnectionFailure(false).build()
    }
}
