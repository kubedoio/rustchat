package io.rustchat.lite.android

import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.Base64
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.authPasswordLoginBody
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.parsePost
import uniffi.rustchat_lite_ffi.parsePostPage
import uniffi.rustchat_lite_ffi.parseTeamUnread
import uniffi.rustchat_lite_ffi.parseUser
import uniffi.rustchat_lite_ffi.parseWsEvent

@RunWith(AndroidJUnit4::class)
class LiveAdvancedSessionReplayBackendTest {
    private val http = BoundedHttpClient()
    private val jsonType = "application/json; charset=utf-8".toMediaType()

    private class TestSocket {
        val frames = LinkedBlockingQueue<String>()
        val closedCodes = CopyOnWriteArrayList<Int>()
        val failures = CopyOnWriteArrayList<Throwable>()
        val closeLatch = CountDownLatch(1)
        val highestSeq = AtomicLong(-1)
        val connectionId = AtomicReference<String>("")
        val listener = object : WebSocketListener() {
            override fun onMessage(webSocket: WebSocket, text: String) {
                try {
                    val obj = JSONObject(text)
                    val seq = obj.optLong("seq", Long.MIN_VALUE)
                    if (seq != Long.MIN_VALUE) highestSeq.accumulateAndGet(seq, ::maxOf)
                    if (obj.optString("event") == "hello") {
                        connectionId.set(obj.optJSONObject("data")?.optString("connection_id").orEmpty())
                    }
                } catch (_: Exception) { }
                frames.offer(text)
            }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, reason) }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) { closedCodes.add(code); closeLatch.countDown() }
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { failures.add(t); closeLatch.countDown() }
        }
    }

    private fun arg(name: String) = InstrumentationRegistry.getArguments().getString(name).orEmpty()

    private fun live(): String {
        val keys = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B", "LITE_PUBLIC_CHANNEL_ID", "LITE_TEAM_ID", "LITE_LIVE_CONTROL_URL", "LITE_LIVE_CONTROL_CAP")
        Assume.assumeTrue(keys.all { arg(it).isNotBlank() })
        return canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
    }

    private fun wsBase(base: String): String = when {
        base.startsWith("https://") -> "wss://" + base.removePrefix("https://")
        else -> "ws://" + base.removePrefix("http://")
    }

    private fun wsClient(): OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS).readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(15, TimeUnit.SECONDS).build()

    private fun closeClient(client: OkHttpClient) {
        client.dispatcher.cancelAll()
        client.connectionPool.evictAll()
        client.dispatcher.executorService.shutdown()
    }

    private fun openSocket(client: OkHttpClient, url: String, token: String, sock: TestSocket): WebSocket {
        val req = Request.Builder().url(url).header("Authorization", "Bearer $token").build()
        assertFalse(req.url.toString().contains(token))
        return client.newWebSocket(req, sock.listener)
    }

    private fun login(base: String, userKey: String, passKey: String, passwordOverride: String? = null): Pair<String, String> {
        val pw = passwordOverride ?: arg(passKey)
        val r = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(arg(userKey), pw))
        assertEquals("login failed for $userKey", 200, r.status)
        val token = r.header("Token") ?: throw AssertionError("login missing Token header")
        return token to parseUser(r.body).id
    }

    private fun meStatus(base: String, token: String): Int = http.get("$base/api/v4/users/me", token, 65536).status

    private fun changePassword(base: String, token: String, current: String, new: String): HttpResult {
        val body = JSONObject().put("current_password", current).put("new_password", new).toString()
        return http.execute(
            Request.Builder().url("$base/api/v4/users/me/password").header("Authorization", "Bearer $token")
                .put(body.toRequestBody(jsonType)).build(),
            65536,
        )
    }

    private fun sessionId(token: String): String {
        val payload = String(Base64.getUrlDecoder().decode(token.split(".")[1]), Charsets.UTF_8)
        return JSONObject(payload).getString("sid")
    }

    private fun control(action: String, extra: JSONObject = JSONObject()): HttpResult {
        val body = extra.put("action", action).toString().toByteArray(Charsets.UTF_8)
        var lastError: java.io.IOException? = null
        repeat(3) { attempt ->
            try {
                return http.execute(
                    Request.Builder().url(arg("LITE_LIVE_CONTROL_URL"))
                        .header("Authorization", "Bearer ${arg("LITE_LIVE_CONTROL_CAP")}")
                        .header("Connection", "close")
                        .post(body.toRequestBody(jsonType)).build(),
                    65536,
                )
            } catch (e: java.io.IOException) {
                lastError = e
                if (attempt < 2) Thread.sleep(250)
            }
        }
        throw lastError ?: java.io.IOException("control request failed")
    }

    private fun expireSession(base: String, token: String, userKey: String) {
        val r = control("expire_session", JSONObject().put("session_id", sessionId(token)).put("user", userKey))
        assertEquals("expire_session control failed", 200, r.status)
        assertFalse(String(r.body).contains(token))
    }

    private fun waitUntil(ms: Long, cond: () -> Boolean): Boolean {
        val end = System.currentTimeMillis() + ms
        while (System.currentTimeMillis() < end) {
            if (runCatching(cond).getOrDefault(false)) return true
            Thread.sleep(100)
        }
        return runCatching(cond).getOrDefault(false)
    }

    @Test
    fun passwordChangeRevokesAllUserASessionsKeepsUserBAndRestores() {
        val base = live()
        val passA = arg("LITE_LIVE_PASS_A")
        val newPass = "LiteAccChg-${UUID.randomUUID().toString().replace("-", "").take(16)}!bB2"
        var passwordNow = passA
        val (tokenA1, userA) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenA2, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val wsClient = wsClient()
        val sockA1 = TestSocket()
        val wsA1 = openSocket(wsClient, "${wsBase(base)}/api/v4/websocket", tokenA1, sockA1)
        val allSecrets = listOf(tokenA1, tokenA2, tokenB, passA, newPass)
        try {
            assertTrue("initial WS hello timeout", waitUntil(15_000) { sockA1.connectionId.get().isNotBlank() })
            assertEquals(200, meStatus(base, tokenA1))
            assertEquals(200, meStatus(base, tokenA2))
            assertEquals(200, meStatus(base, tokenB))

            val wrong = changePassword(base, tokenA1, "wrong-current-${UUID.randomUUID()}", newPass)
            assertTrue("wrong current password must return 4xx, got ${wrong.status}", wrong.status in 400..499)
            val wrongText = String(wrong.body)
            for (s in allSecrets) assertFalse("secret leaked in wrong-password error", wrongText.contains(s))
            assertEquals(200, meStatus(base, tokenA1))
            assertEquals(200, meStatus(base, tokenA2))

            passwordNow = newPass
            val ok = changePassword(base, tokenA1, passA, newPass)
            assertEquals("self password change failed", 200, ok.status)
            val okText = String(ok.body)
            for (s in allSecrets) assertFalse("secret leaked in password-change response", okText.contains(s))

            assertTrue("A1 token still accepted", waitUntil(15_000) { meStatus(base, tokenA1) == 401 })
            assertTrue("A2 token still accepted", waitUntil(15_000) { meStatus(base, tokenA2) == 401 })
            assertTrue("WS did not close after password change", sockA1.closeLatch.await(15, TimeUnit.SECONDS))
            assertTrue("expected WS close 4003, got ${sockA1.closedCodes} failures=${sockA1.failures.size}", sockA1.closedCodes.contains(4003))
            assertEquals(200, meStatus(base, tokenB))
            val oldLogin = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(arg("LITE_LIVE_USER_A"), passA))
            assertEquals(401, oldLogin.status)
            assertFalse(String(oldLogin.body).contains(passA) || String(oldLogin.body).contains(newPass))
            val (freshNewToken, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", newPass)
            assertEquals(200, meStatus(base, freshNewToken))

            val restore = changePassword(base, freshNewToken, newPass, passA)
            assertEquals("password restore failed", 200, restore.status)
            passwordNow = passA
            assertEquals("restoration must revoke acting token too", 401, meStatus(base, freshNewToken))
            val (reloginOld, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
            assertEquals(200, meStatus(base, reloginOld))
            Log.i("LiteAccAdv", "password_change_revocation_and_restore_ok close=${sockA1.closedCodes}")
        } finally {
            try {
                if (passwordNow != passA) {
                    try {
                        val (restoreTok, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", passwordNow)
                        changePassword(base, restoreTok, passwordNow, passA)
                    } catch (_: Throwable) { }
                }
                try {
                    login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
                } catch (_: Throwable) {
                    try {
                        val (restoreTok, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", newPass)
                        changePassword(base, restoreTok, newPass, passA)
                    } catch (_: Throwable) { }
                }
            } finally {
                try { wsA1.close(1000, "done") } catch (_: Throwable) { }
                try { closeClient(wsClient) } catch (_: Throwable) { }
            }
        }
    }

    @Test
    fun expiredSessionRejectedAndOtherAccountIsolated() {
        val base = live()
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val store = SecureSessionStore(context)
        store.clearAll()
        val (tokenA, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        try {
            assertEquals(200, meStatus(base, tokenA))
            assertEquals(200, meStatus(base, tokenB))
            expireSession(base, tokenA, "a")
            assertTrue("expired token still accepted", waitUntil(5_000) { meStatus(base, tokenA) == 401 })
            assertEquals(200, meStatus(base, tokenB))
            val (reloginA, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
            assertEquals(200, meStatus(base, reloginA))

            val auth = AuthSessionController(context, store = store, allowInsecureLocal = true)
            val loginRes = auth.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
            assertTrue(auth.isActive())
            val modelToken = store.active()!!.token
            expireSession(base, modelToken, "a")
            assertTrue("app session token still accepted after expiry", waitUntil(5_000) { meStatus(base, modelToken) == 401 })
            val outcome = auth.restore()
            assertTrue("expected 401 restore to end session, got $outcome", outcome is RestoreOutcome.None)
            assertFalse(auth.isActive())
            assertNull(store.active())
            val genAfter = auth.machine.snapshot().generation
            auth.onHttpUnauthorized()
            assertEquals(genAfter, auth.machine.snapshot().generation)
            assertNull(store.active())
            assertEquals("original password must still work after expiry", 200, meStatus(base, login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A").first))
            assertNotNull(loginRes)
            Log.i("LiteAccAdv", "expired_session_isolation_and_local_wipe_ok")
        } finally {
            store.clearAll()
            try { http.postJson("$base/api/v4/users/logout", tokenB, ByteArray(0)) } catch (_: Exception) { }
        }
    }

    @Test
    fun realReplayWindowExhaustionResyncReconnectAndSnapshotConvergence() {
        val base = live()
        val pubId = arg("LITE_PUBLIC_CHANNEL_ID")
        val teamId = arg("LITE_TEAM_ID")
        val (tokenA, _) = login(base, "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        val (tokenB, _) = login(base, "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        val client = wsClient()
        val wsUrl = "${wsBase(base)}/api/v4/websocket"
        val sockA = TestSocket()
        val wsA = openSocket(client, wsUrl, tokenA, sockA)
        var wsReconnected: WebSocket? = null
        try {
            assertTrue("initial socket connect timeout", waitUntil(15_000) { sockA.connectionId.get().isNotBlank() })
            Thread.sleep(500)
            val oldCid = sockA.connectionId.get()
            val cursorC = sockA.highestSeq.get().coerceAtLeast(0L)
            val tag = "acc-replay-${UUID.randomUUID().toString().take(8)}"
            val burstCount = 150
            val markerIds = ConcurrentHashMap.newKeySet<String>()
            val messages = (0 until burstCount).map { "$tag-burst-$it" }.toSet()
            val pool = Executors.newFixedThreadPool(8)
            val errors = CopyOnWriteArrayList<String>()
            try {
                val futures = (0 until burstCount).map { i ->
                    pool.submit {
                        try {
                            val msg = "$tag-burst-$i"
                            val body = JSONObject().put("channel_id", pubId).put("message", msg)
                                .put("client_msg_id", UUID.randomUUID().toString()).toString()
                            val r = http.postJson("$base/api/v4/posts", tokenB, body.toByteArray(Charsets.UTF_8), 1024 * 1024)
                            if (r.status in 200..299) {
                                val pid = parsePost(r.body).id
                                markerIds.add(pid)
                            } else errors.add("post $i status ${r.status}")
                        } catch (t: Throwable) {
                            errors.add("post $i error ${t.javaClass.simpleName}")
                        }
                    }
                }
                for (f in futures) f.get(60, TimeUnit.SECONDS)
            } finally {
                pool.shutdownNow()
            }
            assertTrue("burst post errors: ${errors.size} first=${errors.take(3)}", errors.isEmpty())
            assertEquals(burstCount, markerIds.size)
            assertTrue(
                "socket A did not advance >=135 seq past cursor (C=$cursorC now=${sockA.highestSeq.get()})",
                waitUntil(45_000) { sockA.highestSeq.get() - cursorC >= 135L },
            )
            assertTrue("socket A closed unexpectedly during burst", sockA.closedCodes.isEmpty())

            wsA.close(1000, "resume-retry")
            sockA.closeLatch.await(5, TimeUnit.SECONDS)

            val resumeUrl = base.toHttpUrl().newBuilder().encodedPath("/api/v4/websocket")
                .addQueryParameter("connection_id", oldCid)
                .addQueryParameter("sequence_number", cursorC.toString())
                .build()
            assertNull(resumeUrl.queryParameter("token"))
            val req = Request.Builder().url(resumeUrl).header("Authorization", "Bearer $tokenA").build()
            assertFalse(req.url.toString().contains(tokenA))

            val sockB = TestSocket()
            val reconnected = client.newWebSocket(req, sockB.listener)
            wsReconnected = reconnected
            val ordered = mutableListOf<JSONObject>()
            val deadline = System.currentTimeMillis() + 20_000
            var sawResync: JSONObject? = null
            var sawHello: JSONObject? = null
            var sawInitial: JSONObject? = null
            val resyncIdxList = mutableListOf<Int>()
            val helloIdxList = mutableListOf<Int>()
            val initialIdxList = mutableListOf<Int>()
            while (System.currentTimeMillis() < deadline && (sawResync == null || sawHello == null || sawInitial == null)) {
                val raw = sockB.frames.poll(1, TimeUnit.SECONDS) ?: continue
                val obj = JSONObject(raw)
                val ev = obj.optString("event")
                if (ev == "resync_required" && sawResync == null) { sawResync = obj; resyncIdxList.add(ordered.size) }
                if (ev == "hello" && sawHello == null) { sawHello = obj; helloIdxList.add(ordered.size) }
                if (ev == "initial_load" && obj.has("seq") && sawInitial == null) { sawInitial = obj; initialIdxList.add(ordered.size) }
                ordered.add(obj)
            }
            assertNotNull("resync_required not received on resume", sawResync)
            assertNotNull("hello not received on resume", sawHello)
            assertNotNull("initial_load not received on resume", sawInitial)
            val resync = sawResync!!
            val hello = sawHello!!
            val initial = sawInitial!!
            assertTrue("resync_required must precede hello", resyncIdxList.first() < helloIdxList.first())
            assertTrue("hello must precede initial_load", helloIdxList.first() < initialIdxList.first())

            val resyncData = resync.getJSONObject("data")
            assertEquals("replay_window_exceeded", resyncData.getString("reason"))
            assertTrue("resync last_seq must be non-null", resyncData.has("last_seq") && !resyncData.isNull("last_seq"))
            val newCid = hello.getJSONObject("data").getString("connection_id")
            assertTrue(newCid.isNotBlank() && newCid != oldCid)
            assertEquals(newCid, resyncData.getString("connection_id"))
            assertEquals(0L, hello.getLong("seq"))
            assertTrue(initial.getLong("seq") > 0L)

            val ffiResync = parseWsEvent(resync.toString().toByteArray(Charsets.UTF_8))
            assertEquals("resync_required", ffiResync.kind)
            assertEquals("replay_window_exceeded", ffiResync.reason)
            assertNotNull(ffiResync.lastSeq)
            assertEquals(newCid, ffiResync.connectionId)

            val foundIds = ConcurrentHashMap.newKeySet<String>()
            val foundMessages = ConcurrentHashMap.newKeySet<String>()
            val allSeenIds = CopyOnWriteArrayList<String>()
            var pages = 0
            for (page in 0 until 5) {
                val r = http.get("$base/api/v4/channels/$pubId/posts?page=$page&per_page=200", tokenA, 4 * 1024 * 1024)
                assertEquals(200, r.status)
                val parsed = parsePostPage(r.body)
                assertEquals(parsed.order.size, parsed.order.toSet().size)
                allSeenIds.addAll(parsed.order)
                pages++
                for (id in parsed.order) {
                    val post = parsed.posts.firstOrNull { it.id == id }
                    if (id in markerIds) foundIds.add(id)
                    if (post != null && post.message in messages) foundMessages.add(post.message)
                }
                if (foundIds.size == markerIds.size || parsed.order.isEmpty()) break
            }
            assertEquals("burst posts missing from authoritative snapshot", markerIds.size, foundIds.size)
            assertEquals("burst message markers missing from authoritative snapshot", messages.size, foundMessages.size)
            assertEquals("duplicate post IDs across snapshot pages", allSeenIds.size, allSeenIds.toSet().size)
            assertTrue(pages >= 1)

            val viewBody = JSONObject().put("channel_id", pubId).toString().toByteArray(Charsets.UTF_8)
            val view = http.postJson("$base/api/v4/channels/members/me/view", tokenA, viewBody, 65536)
            assertEquals(200, view.status)
            assertTrue("team unread did not converge to 0", waitUntil(15_000) {
                val r = http.get("$base/api/v4/users/me/teams/$teamId/unread", tokenA, 65536)
                r.status == 200 && parseTeamUnread(r.body).msgCount == 0L
            })

            Thread.sleep(500)
            while (sockB.frames.poll() != null) { }
            val liveMsg = "$tag-live-after-resume"
            val liveBody = JSONObject().put("channel_id", pubId).put("message", liveMsg)
                .put("client_msg_id", UUID.randomUUID().toString()).toString()
            val livePost = http.postJson("$base/api/v4/posts", tokenB, liveBody.toByteArray(Charsets.UTF_8), 65536)
            assertTrue(livePost.status in 200..299)
            val livePid = parsePost(livePost.body).id
            val seqs = mutableListOf<Long>()
            val liveDeadline = System.currentTimeMillis() + 15_000
            var liveSeen = false
            while (System.currentTimeMillis() < liveDeadline && !liveSeen) {
                val raw = sockB.frames.poll(1, TimeUnit.SECONDS) ?: continue
                val obj = JSONObject(raw)
                if (obj.has("seq") && obj.optLong("seq") > 0) seqs.add(obj.getLong("seq"))
                if (obj.optString("event") == "posted") {
                    val data = obj.optJSONObject("data")
                    val postStr = data?.optString("post")
                    if (postStr != null && runCatching { JSONObject(postStr).getString("id") }.getOrNull() == livePid) liveSeen = true
                }
            }
            assertTrue("live peer post did not arrive after resync", liveSeen)
            assertTrue("sequenced frames must be continuous", seqs.zipWithNext().all { (a, b) -> b == a + 1 })
            assertTrue("reconnected socket closed unexpectedly", sockB.closedCodes.isEmpty())
            assertTrue(sockB.failures.isEmpty())
            Log.i("LiteAccAdv", "replay_window_resync_snapshot_converged cursor=$cursorC newSeq=${seqs.lastOrNull()} burst=$burstCount pages=$pages")
        } finally {
            try {
                try { wsA.close(1000, "cleanup") } catch (_: Throwable) { }
                try { wsReconnected?.close(1000, "cleanup") } catch (_: Throwable) { }
            } finally {
                try { closeClient(client) } catch (_: Throwable) { }
            }
        }
    }

}
