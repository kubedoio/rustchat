package io.rustchat.lite.android

import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.Base64
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*

@RunWith(AndroidJUnit4::class)
class LiveWsSyncBackendTest {
    private val http = BoundedHttpClient()
    private val jsonType = "application/json; charset=utf-8".toMediaType()

    private class Rec(private val store: ConcurrentHashMap<String, PostRecord>? = null, private val onInitialLoad: () -> Unit = {}) : ForegroundWsSync.Callbacks {
        val events = CopyOnWriteArrayList<WsEventRecord>()
        val authCount = AtomicInteger()
        val authLatch = CountDownLatch(1)
        override fun onEvents(events: List<WsEventRecord>) {
            this.events.addAll(events)
            for (e in events) {
                if (store != null) e.post?.let { p -> if (p.deleteAt == 0L) store[p.id] = p }
                if (e.eventName == "initial_load") onInitialLoad()
            }
        }
        override fun onAuthRequired() { authCount.incrementAndGet(); authLatch.countDown() }
    }

    private fun arg(name: String) = InstrumentationRegistry.getArguments().getString(name).orEmpty()

    private fun live(): String {
        val keys = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B", "LITE_LIVE_CHANNEL_ID")
        Assume.assumeTrue(keys.all { arg(it).isNotBlank() })
        return canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
    }

    private fun login(base: String, userKey: String, passKey: String): Pair<String, String> {
        val r = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(arg(userKey), arg(passKey)))
        assertEquals(200, r.status)
        return r.header("Token")!! to parseUser(r.body).id
    }

    private fun createPost(base: String, token: String, channelId: String, msg: String): String {
        val body = JSONObject().put("channel_id", channelId).put("message", msg).put("client_msg_id", UUID.randomUUID().toString()).toString().toByteArray()
        val r = http.postJson("$base/api/v4/posts", token, body, 1024 * 1024)
        assertTrue("create post status ${r.status}", r.status in 200..299)
        return parsePost(r.body).id
    }

    private fun waitUntil(ms: Long, cond: () -> Boolean): Boolean {
        val end = System.currentTimeMillis() + ms
        while (System.currentTimeMillis() < end) { if (cond()) return true; Thread.sleep(50) }
        return cond()
    }

    private fun fetchPage(base: String, token: String, channelId: String): List<PostRecord>? {
        val r = http.get("$base/api/v4/channels/$channelId/posts?per_page=200", token, 4 * 1024 * 1024)
        return if (r.status == 200) parsePostPage(r.body).posts else null
    }

    @Test
    fun livePeerPostedEditDeleteEventsArriveAndDedup() {
        val base = live(); val channelId = arg("LITE_LIVE_CHANNEL_ID")
        val (tokenA, userA) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val engine = FfiSyncEngine(base, userA, true); val rec = Rec()
        val bridge = ForegroundWsSync(base, { tokenA }, engine, rec, {}, true)
        try {
            bridge.startForeground()
            assertTrue("connect timeout", waitUntil(15_000) { engine.phase() == "connected" })
            val marker = "ws578-${UUID.randomUUID()}"; val edited = "$marker-edit"
            val pid = createPost(base, tokenB, channelId, marker)
            assertTrue("posted timeout", waitUntil(10_000) { rec.events.any { it.kind == "posted" && it.post?.id == pid && it.post?.message == marker } })
            val patch = Request.Builder().url("$base/api/v4/posts/$pid/patch").header("Authorization", "Bearer $tokenB")
                .put(JSONObject().put("message", edited).toString().toRequestBody(jsonType)).build()
            http.execute(patch).let { assertTrue("patch status ${it.status}", it.status in 200..299) }
            assertTrue("edit timeout", waitUntil(10_000) { rec.events.any { it.kind == "post_edited" && it.post?.id == pid && it.post?.message == edited } })
            val del = Request.Builder().url("$base/api/v4/posts/$pid").header("Authorization", "Bearer $tokenB").delete().build()
            http.execute(del).let { assertTrue("delete status ${it.status}", it.status in 200..299) }
            assertTrue("delete timeout", waitUntil(10_000) { rec.events.any { it.kind == "post_deleted" && it.post?.id == pid && (it.post?.deleteAt ?: 0) > 0 } })
            val seqs = rec.events.filter { it.kind in listOf("posted", "post_edited", "post_deleted") }.mapNotNull { it.seq }
            assertEquals("duplicate sequenced business events", seqs.size, seqs.toSet().size)
            assertFalse(engine.needsReauth()); assertEquals(0, rec.authCount.get())
        } finally { bridge.close() }
    }

    @Test
    fun liveReconnectReplayDedupAndOrdering() {
        val base = live(); val channelId = arg("LITE_LIVE_CHANNEL_ID")
        val (tokenA, userA) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val converged = ConcurrentHashMap<String, PostRecord>()
        val snapFetches = AtomicInteger(); val effectLoads = AtomicInteger(); val snapDupIds = AtomicInteger()
        val engine = FfiSyncEngine(base, userA, true)
        val refresh = {
            val posts = fetchPage(base, tokenA, channelId)
            if (posts != null) {
                snapFetches.incrementAndGet(); snapDupIds.addAndGet(posts.size - posts.map { it.id }.toSet().size)
                for (p in posts) converged[p.id] = p
            }
        }
        val rec = Rec(converged) { Thread { refresh() }.start() }
        val bridge = ForegroundWsSync(base, { tokenA }, engine, rec, { effectLoads.incrementAndGet(); refresh() }, true)
        try {
            bridge.startForeground()
            assertTrue(waitUntil(15_000) { engine.phase() == "connected" })
            val beforeSeq = engine.cursorSeq()
            bridge.setForeground(false)
            assertTrue(waitUntil(5_000) { engine.phase() == "paused" })
            val offlineMsg = "offline-${UUID.randomUUID()}"
            val offlineId = createPost(base, tokenB, channelId, offlineMsg)
            Thread.sleep(400)
            assertEquals("paused", engine.phase())
            assertTrue("background delivered event", rec.events.none { it.post?.id == offlineId })
            val resumePath = engine.connectPath()
            assertTrue(resumePath.contains("connection_id=") && resumePath.contains("sequence_number=$beforeSeq"))
            bridge.setForeground(true)
            assertTrue("resume connect timeout", waitUntil(20_000) { engine.phase() == "connected" })
            assertTrue("resume converge timeout", waitUntil(20_000) { converged.containsKey(offlineId) })
            assertTrue(engine.cursorSeq() >= beforeSeq)
            val offlinePosted = rec.events.count { it.kind == "posted" && it.post?.id == offlineId }
            assertTrue(snapFetches.get() >= 1 || offlinePosted >= 1)
            assertTrue("duplicate offline posted delivery: $offlinePosted", offlinePosted <= 1)
            assertEquals(1, converged.values.count { it.message == offlineMsg })
            assertEquals(converged.size, converged.values.distinctBy { it.id }.size)
            assertEquals(0, snapDupIds.get())
            val seqs = rec.events.filter { it.kind in listOf("posted", "post_edited", "post_deleted") }.mapNotNull { it.seq }
            assertEquals(seqs.size, seqs.toSet().size)
            assertTrue(seqs.zipWithNext().all { it.first <= it.second })
            assertTrue(engine.cursorConnectionId() != null)
            Log.i("LiteWsE2E", "resume_converged beforeSeq=$beforeSeq afterSeq=${engine.cursorSeq()} offlinePosted=$offlinePosted loaderCalls=${snapFetches.get()} bridgeEffectLoads=${effectLoads.get()}")
        } finally { bridge.close() }
    }

    @Test
    fun liveServerRestartRecovery() {
        val base = live(); val channelId = arg("LITE_LIVE_CHANNEL_ID")
        val (tokenA, userA) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val converged = ConcurrentHashMap<String, PostRecord>()
        val snapCalls = AtomicInteger(); val lastSnapSize = AtomicInteger(-1); val lastSnapDistinct = AtomicInteger(-2)
        val manualRetries = AtomicInteger(); val tokenCalls = AtomicInteger()
        val engine = FfiSyncEngine(base, userA, true); val rec = Rec(converged)
        val refresh = {
            val deadline = System.currentTimeMillis() + 45_000
            var posts: List<PostRecord>? = null
            while (posts == null && System.currentTimeMillis() < deadline) {
                posts = try { fetchPage(base, tokenA, channelId) } catch (_: Exception) { null }
                if (posts == null) Thread.sleep(500)
            }
            if (posts != null) {
                lastSnapSize.set(posts.size); lastSnapDistinct.set(posts.map { it.id }.toSet().size)
                snapCalls.incrementAndGet(); for (p in posts) converged[p.id] = p
            }
        }
        val bridge = ForegroundWsSync(base, { tokenCalls.incrementAndGet(); tokenA }, engine, rec, refresh, true)
        try {
            bridge.startForeground()
            assertTrue("initial connect timeout", waitUntil(15_000) { engine.phase() == "connected" })
            Log.i("LiteWsE2E", "phase_connected_initial")
            val msg1 = "pre-restart-${UUID.randomUUID()}"; val msg2 = "post-restart-${UUID.randomUUID()}"
            createPost(base, tokenB, channelId, msg1)
            assertTrue("msg1 live/snapshot timeout", waitUntil(15_000) { converged.values.any { it.message == msg1 } })
            val cidBefore = engine.cursorConnectionId()
            Log.i("LiteWsE2E", "ready_for_restart")
            Thread.sleep(4000)
            val deadline2 = System.currentTimeMillis() + 60_000
            var posted2 = false
            while (!posted2 && System.currentTimeMillis() < deadline2) {
                try { createPost(base, tokenB, channelId, msg2); posted2 = true } catch (_: Throwable) { Thread.sleep(1000) }
            }
            assertTrue("msg2 not posted within deadline", posted2)
            Log.i("LiteWsE2E", "msg2_posted")
            assertTrue("bridge WS convergence timeout", waitUntil(30_000) { engine.phase() == "connected" && tokenCalls.get() >= 2 && converged.values.any { it.message == msg1 } && converged.values.any { it.message == msg2 } })
            assertFalse("restart required reauth", engine.needsReauth())
            assertEquals("connected", engine.phase())
            assertEquals(0, manualRetries.get())
            assertTrue("no reconnect socket opened after restart", tokenCalls.get() >= 2)
            assertTrue("msg1 missing from bridge convergence", converged.values.any { it.message == msg1 })
            assertTrue("msg2 missing from bridge convergence", converged.values.any { it.message == msg2 })
            val allIds = converged.values.map { it.id }
            assertEquals(allIds.size, allIds.toSet().size)
            assertTrue(engine.cursorConnectionId() != null)
            val verify = fetchPage(base, tokenA, channelId)
            assertTrue("authoritative fetch failed", verify != null)
            assertTrue(verify!!.any { it.message == msg1 } && verify.any { it.message == msg2 })
            assertEquals(verify.size, verify.map { it.id }.toSet().size)
            if (lastSnapSize.get() >= 0) assertEquals("duplicate ids in bridge snapshot", lastSnapSize.get(), lastSnapDistinct.get())
            Log.i("LiteWsE2E", "phase_recovered socketOpens=${tokenCalls.get()} bridgeRefreshSnapshots=${snapCalls.get()} manualRetries=${manualRetries.get()} cursorSeq=${engine.cursorSeq()} sameCidResumed=${cidBefore == engine.cursorConnectionId()} dedupSize=${converged.size}")
        } finally { bridge.close() }
    }

    @Test
    fun liveRevocationDuringActiveWssStopsWithoutReconnectLoop() {
        val base = live()
        val (tokenA1, userA) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenA2, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val sid = JSONObject(String(Base64.getUrlDecoder().decode(tokenA1.split(".")[1]), Charsets.UTF_8)).getString("sid")
        val calls = AtomicInteger(); val rec = Rec()
        val bridge = ForegroundWsSync(base, { calls.incrementAndGet(); tokenA1 }, FfiSyncEngine(base, userA, true), rec, {}, true)
        try {
            bridge.startForeground()
            assertTrue("connect timeout", waitUntil(15_000) { bridge.engine.phase() == "connected" })
            val revoke = http.postJson("$base/api/v4/users/me/sessions/revoke", tokenA2, JSONObject().put("session_id", sid).toString().toByteArray(), 65536)
            assertEquals(200, revoke.status)
            assertTrue("onAuthRequired timeout", rec.authLatch.await(20, TimeUnit.SECONDS))
            assertTrue(bridge.engine.needsReauth()); assertEquals("terminal_auth", bridge.engine.phase())
            val opensAtAuth = calls.get()
            bridge.retryNow(); bridge.setForeground(false); bridge.setForeground(true); Thread.sleep(3000)
            assertEquals("reconnect attempted after terminal auth", opensAtAuth, calls.get())
            assertEquals(1, rec.authCount.get())
            assertEquals(401, http.get("$base/api/v4/users/me", tokenA1, 65536).status)
            assertEquals(200, http.get("$base/api/v4/users/me", tokenA2, 65536).status)
            assertEquals(200, http.get("$base/api/v4/users/me", tokenB, 65536).status)
            Log.i("LiteWsE2E", "revocation_stopped socketOpens=$opensAtAuth afterAuthOpens=${calls.get() - opensAtAuth} expectedCloseCode=4001")
        } finally { bridge.close() }
    }
}
