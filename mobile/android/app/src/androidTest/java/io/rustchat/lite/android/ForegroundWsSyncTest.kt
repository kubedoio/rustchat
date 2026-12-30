package io.rustchat.lite.android

import java.util.UUID
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.*
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import uniffi.rustchat_lite_ffi.*

class ForegroundWsSyncTest {
    private val token = "test-jwt-secret-9f8e7d"
    private val userId = normalizeId(UUID.randomUUID().toString()); private val channelId = normalizeId(UUID.randomUUID().toString())
    private val cid = "11111111-2222-3333-4444-555555555555"; private val pA = normalizeId(UUID.nameUUIDFromBytes("a".toByteArray()).toString())
    private val pB = normalizeId(UUID.nameUUIDFromBytes("b".toByteArray()).toString()); private val pC = normalizeId(UUID.nameUUIDFromBytes("c".toByteArray()).toString())

    private class Recorder : ForegroundWsSync.Callbacks {
        val events = CopyOnWriteArrayList<WsEventRecord>(); val auth = AtomicInteger(); val phases = CopyOnWriteArrayList<String>()
        override fun onEvents(events: List<WsEventRecord>) { this.events.addAll(events) }; override fun onAuthRequired() { auth.incrementAndGet() }; override fun onPhaseChanged(phase: String) { phases.add(phase) }
    }

    private fun serverListener(onOpen: (WebSocket) -> Unit = {}) = object : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) { onOpen(webSocket) }; override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, reason) }
    }
    private fun upgrade(onOpen: (WebSocket) -> Unit = {}) = MockResponse.Builder().webSocketUpgrade(serverListener(onOpen)).build()
    private fun hello(seq: Long = 0) = "{\"seq\":$seq,\"event\":\"hello\",\"data\":{\"connection_id\":\"$cid\",\"server_version\":\"rustchat-0.6.2\",\"protocol_version\":\"1.0\"}}"
    private fun resync() = "{\"event\":\"resync_required\",\"data\":{\"reason\":\"queue_full\",\"connection_id\":\"$cid\"}}"
    private fun posted(seq: Long, pid: String): String {
        val p = JSONObject().put("id", pid).put("channel_id", channelId).put("user_id", userId).put("root_id", "")
            .put("message", "m$seq").put("type", "").put("create_at", 1L).put("update_at", 1L).put("delete_at", 0L).put("is_pinned", false)
        return JSONObject().put("seq", seq).put("event", "posted").put("data", JSONObject().put("post", p.toString()).put("channel_type", "O").put("sender_name", "u")).toString()
    }
    private fun mkBridge(server: MockWebServer, rec: Recorder, calls: AtomicInteger = AtomicInteger(), loader: () -> Unit = {}): ForegroundWsSync {
        val o = canonicalServerOrigin(server.url("/").toString().trimEnd('/'), true)
        return ForegroundWsSync(o, { calls.incrementAndGet(); token }, FfiSyncEngine(o, userId, true), rec, loader, true)
    }
    private fun waitFor(ms: Long = 5000, cond: () -> Boolean): Boolean {
        val end = System.currentTimeMillis() + ms; while (System.currentTimeMillis() < end) { if (cond()) return true; Thread.sleep(20) }; return cond()
    }
    @Test fun headerBearerAuthReceivesHelloAndDedupesPostedFrames() {
        val server = MockWebServer(); val serverSocket = AtomicReference<WebSocket>()
        server.enqueue(upgrade { ws -> serverSocket.set(ws); ws.send(hello()) }); server.start()
        val rec = Recorder(); val b = mkBridge(server, rec)
        try { b.startForeground(); assertTrue("hello timeout", waitFor { rec.events.any { it.kind == "hello" } && b.engine.phase() == "connected" })
            val req = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertEquals("Bearer $token", req.headers["Authorization"]); assertEquals("/api/v4/websocket", req.url.encodedPath)
            assertFalse(req.url.toString().contains(token)); val ws = serverSocket.get()!!; ws.send(posted(2, pA)); ws.send(posted(2, pA)); ws.send(posted(3, pB))
            assertTrue("posted barrier timeout", waitFor { rec.events.any { it.post?.id == pB } }); assertEquals(listOf(pA, pB), rec.events.filter { it.kind == "posted" }.map { it.post?.id }); assertEquals(3L, b.engine.cursorSeq())
        } finally { b.close(); server.close() }
    }
    @Test fun foregroundResumeReconnectsWithCursorAndDropsBackgroundFrames() {
        val server = MockWebServer(); val sockets = ConcurrentLinkedQueue<WebSocket>(); val opens = AtomicInteger()
        val listener = serverListener { ws ->
            sockets.add(ws)
            if (opens.incrementAndGet() == 1) ws.send(hello()) else { ws.send(hello(2)); ws.send(posted(2, pC)); ws.send(posted(3, pB)) }
        }
        server.enqueue(MockResponse.Builder().webSocketUpgrade(listener).build()); server.enqueue(MockResponse.Builder().webSocketUpgrade(listener).build()); server.start(); val rec = Recorder(); val b = mkBridge(server, rec)
        try { b.startForeground(); assertTrue(waitFor { b.engine.phase() == "connected" }); sockets.first().send(posted(2, pA)); assertTrue(waitFor { b.engine.cursorSeq() == 2L })
            b.setForeground(false); assertTrue(waitFor { b.engine.phase() == "paused" }); Thread.sleep(300); assertEquals(1, server.requestCount); b.setForeground(true); assertTrue(waitFor { rec.events.any { it.post?.id == pB } && b.engine.phase() == "connected" })
            val r1 = server.takeRequest(5, TimeUnit.SECONDS)!!; val r2 = server.takeRequest(5, TimeUnit.SECONDS)!!; assertEquals("/api/v4/websocket", r1.url.encodedPath); assertEquals(cid, r2.url.queryParameter("connection_id")); assertEquals("2", r2.url.queryParameter("sequence_number"))
            assertEquals("Bearer $token", r2.headers["Authorization"]); assertFalse(r2.url.toString().contains(token))
            assertEquals(listOf(pA, pB), rec.events.filter { it.kind == "posted" }.map { it.post?.id }); assertEquals(3L, b.engine.cursorSeq())
        } finally { b.close(); server.close() }
    }
    @Test fun unauthorized401AndTerminalClose4001NeverReconnect() {
        val s401 = MockWebServer(); s401.enqueue(MockResponse.Builder().code(401).build()); s401.start()
        val rec1 = Recorder(); val calls1 = AtomicInteger(); val b1 = mkBridge(s401, rec1, calls1)
        try { b1.startForeground(); assertTrue(waitFor { rec1.auth.get() == 1 }); assertTrue(b1.engine.needsReauth()); assertEquals("terminal_auth", b1.engine.phase())
            b1.setForeground(true); b1.retryNow(); Thread.sleep(300)
            assertEquals(1, s401.requestCount); assertEquals(1, calls1.get()); assertEquals(1, rec1.auth.get()); assertFalse(s401.takeRequest(1, TimeUnit.SECONDS)!!.url.toString().contains(token))
        } finally { b1.close(); s401.close() }
        val sAuth = MockWebServer(); sAuth.enqueue(upgrade { ws -> ws.send(hello()); ws.close(4001, "revoked") }); sAuth.start()
        val rec2 = Recorder(); val calls2 = AtomicInteger(); val b2 = mkBridge(sAuth, rec2, calls2)
        try { b2.startForeground(); assertTrue(waitFor { rec2.auth.get() == 1 }); assertTrue(b2.engine.needsReauth()); assertEquals("terminal_auth", b2.engine.phase())
            b2.setForeground(false); b2.setForeground(true); b2.retryNow(); Thread.sleep(300)
            assertEquals(1, sAuth.requestCount); assertEquals(1, calls2.get()); assertEquals(1, rec2.auth.get())
        } finally { b2.close(); sAuth.close() }
    }
    @Test fun nonAuthClose1012ReconnectsWithEngineBackoff() {
        val server = MockWebServer()
        server.enqueue(upgrade { it.close(1012, "restart") }); server.enqueue(upgrade { it.send(hello()) }); server.start()
        val calls = AtomicInteger(); val b = mkBridge(server, Recorder(), calls)
        try { b.startForeground(); assertTrue(waitFor(10000) { server.requestCount == 2 && b.engine.phase() == "connected" }); assertEquals(2, calls.get())
        } finally { b.close(); server.close() }
    }
    @Test fun snapshotRefreshCoalescesAndExceptionStillCompletes() {
        val server = MockWebServer(); val ws = AtomicReference<WebSocket>()
        server.enqueue(upgrade { w -> ws.set(w); w.send(hello()) }); server.start()
        val loads = AtomicInteger(); val firstStarted = CountDownLatch(1); val release = CountDownLatch(1)
        val rec = Recorder(); val b = mkBridge(server, rec, loader = { if (loads.incrementAndGet() == 1) { firstStarted.countDown(); release.await(5, TimeUnit.SECONDS) } })
        try { b.startForeground(); assertTrue(waitFor { b.engine.phase() == "connected" })
            ws.get().send(resync()); assertTrue(firstStarted.await(5, TimeUnit.SECONDS)); assertTrue(b.engine.snapshotInFlight())
            ws.get().send(resync()); ws.get().send(resync()); assertTrue(waitFor { rec.events.count { it.kind == "resync_required" } == 3 }); release.countDown()
            assertTrue(waitFor { loads.get() == 2 && !b.engine.snapshotInFlight() }); Thread.sleep(200); assertEquals(2, loads.get())
        } finally { b.close(); server.close() }
        val s2 = MockWebServer(); val w2 = AtomicReference<WebSocket>(); s2.enqueue(upgrade { w -> w2.set(w); w.send(hello()) }); s2.start(); val loads2 = AtomicInteger(); val b2 = mkBridge(s2, Recorder(), loader = { loads2.incrementAndGet(); throw RuntimeException("boom") })
        try { b2.startForeground(); assertTrue(waitFor { b2.engine.phase() == "connected" }); w2.get().send(resync()); assertTrue(waitFor { loads2.get() == 1 && !b2.engine.snapshotInFlight() })
        } finally { b2.close(); s2.close() }
    }
    @Test fun backgroundDuringSnapshotClearsFlagAndAllowsResumeRefresh() {
        val server = MockWebServer(); val ws = AtomicReference<WebSocket>()
        server.enqueue(upgrade { w -> ws.set(w); w.send(hello()) }); server.enqueue(upgrade { w -> ws.set(w); w.send(hello()) }); server.start()
        val loads = AtomicInteger(); val started = CountDownLatch(1); val release = CountDownLatch(1)
        val b = mkBridge(server, Recorder(), loader = { if (loads.incrementAndGet() == 1) { started.countDown(); release.await(5, TimeUnit.SECONDS) } })
        try { b.startForeground(); assertTrue(waitFor { b.engine.phase() == "connected" }); ws.get().send(resync())
            assertTrue(started.await(5, TimeUnit.SECONDS)); b.setForeground(false); release.countDown()
            assertTrue("snapshot flag stuck", waitFor { !b.engine.snapshotInFlight() }); b.setForeground(true); assertTrue(waitFor { b.engine.phase() == "connected" }); ws.get().send(resync())
            assertTrue("resume refresh missing", waitFor(8000) { loads.get() >= 2 && !b.engine.snapshotInFlight() }); Thread.sleep(150)
            assertTrue("flag settled", loads.get() >= 2 && !b.engine.snapshotInFlight())
        } finally { b.close(); server.close() }
    }
    private class CountingEngine(origin: String, uid: String) : FfiSyncEngine(origin, uid, true) {
        val completes = AtomicInteger()
        override fun onSnapshotComplete(): FfiSyncBatch { completes.incrementAndGet(); return super.onSnapshotComplete() }
    }
    @Test fun callbackOrderMatchesEngineTransitionsAndStopsAfterClose() {
        val server = MockWebServer(); val serverWs = AtomicReference<WebSocket>(); server.enqueue(upgrade { w -> serverWs.set(w); w.send(hello()) }); server.start(); val log = CopyOnWriteArrayList<String>()
        val cb = object : ForegroundWsSync.Callbacks {
            override fun onEvents(events: List<WsEventRecord>) { events.forEach { log.add("ev:${it.kind}") } }; override fun onPhaseChanged(phase: String) { log.add("phase:$phase") }; override fun onAuthRequired() { log.add("auth") }
        }
        val o = canonicalServerOrigin(server.url("/").toString().trimEnd('/'), true); val b = ForegroundWsSync(o, { token }, FfiSyncEngine(o, userId, true), cb, {}, true)
        try {
            b.startForeground(); assertEquals("phase:connecting", log.first()); assertTrue(waitFor { log.contains("phase:connected") })
            serverWs.get().send(posted(1, pA)); assertTrue(waitFor { log.contains("ev:posted") }); b.setForeground(false)
            val seq = listOf("phase:connecting", "ev:hello", "phase:connected", "ev:posted", "phase:paused").map { log.indexOf(it) }
            assertEquals("order $log", "phase:paused", log.last()); assertTrue("order $log", seq.zipWithNext().all { (a, z) -> a in 0 until z })
            val n = log.size; b.close(); Thread.sleep(200); assertEquals(n, log.size)
        } finally { b.close(); server.close() }
    }
    @Test fun socketCloseDuringSnapshotDropsStaleCompletion() {
        val server = MockWebServer(); val ws = AtomicReference<WebSocket>()
        server.enqueue(upgrade { w -> ws.set(w); w.send(hello()) }); server.start()
        val started = CountDownLatch(1); val release = CountDownLatch(1); val finished = CountDownLatch(1); val loads = AtomicInteger(); val loader: () -> Unit = { if (loads.incrementAndGet() == 1) { started.countDown(); release.await(5, TimeUnit.SECONDS) }; finished.countDown() }
        val o = canonicalServerOrigin(server.url("/").toString().trimEnd('/'), true); val engine = CountingEngine(o, userId); val b = ForegroundWsSync(o, { token }, engine, Recorder(), loader, true)
        try {
            b.startForeground(); assertTrue(waitFor { b.engine.phase() == "connected" }); ws.get().send(resync())
            assertTrue(started.await(5, TimeUnit.SECONDS)); ws.get().close(1012, "restart"); assertTrue(waitFor { b.engine.phase() == "idle" })
            engine.setForeground(false); release.countDown(); assertTrue(finished.await(5, TimeUnit.SECONDS)); Thread.sleep(200)
            assertEquals(0, engine.completes.get()); assertEquals(1, loads.get()); assertEquals("paused", b.engine.phase())
        } finally { b.close(); server.close() }
    }
}
