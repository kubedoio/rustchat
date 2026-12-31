package io.rustchat.lite.android
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.Base64
import java.util.UUID
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.*
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*
@RunWith(AndroidJUnit4::class)
class LiteAppStateTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val http = BoundedHttpClient()
    private var state: LiteAppState? = null
    @After fun tearDown() { state?.close(); state = null; runCatching { SecureSessionStore(context).clearAll() } }
    private fun arg(k: String) = InstrumentationRegistry.getArguments().getString(k).orEmpty()
    private fun liveBase(): String {
        val keys = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B", "LITE_LIVE_CHANNEL_ID")
        Assume.assumeTrue(keys.all { arg(it).isNotBlank() }); return canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
    }
    private fun tokenFor(base: String, user: String, pass: String): String {
        val r = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(user, pass)); assertEquals(200, r.status); return r.header("Token")!!
    }
    private fun posts(base: String, token: String, ch: String) = parsePostPage(http.get("$base/api/v4/channels/$ch/posts?per_page=200", token, 4 * 1024 * 1024).body).posts
    private fun waitUntil(ms: Long, cond: () -> Boolean) = (0 until ms step 100).firstOrNull { cond() || run { Thread.sleep(100); false } } != null || cond()
    private class RecordingTransport : MessagingTransport {
        val tokens = java.util.Collections.synchronizedList(mutableListOf<String?>()); val posts = java.util.Collections.synchronizedList(mutableListOf<Pair<String, JSONObject>>())
        override fun get(url: String, token: String?): HttpResult { tokens.add(token); return HttpResult(200, emptyList(), (if (url.contains("/posts")) "{\"order\":[],\"posts\":{}}" else "[]").toByteArray()) }
        override fun post(url: String, token: String?, body: ByteArray): HttpResult { posts.add(url to JSONObject(String(body))); return HttpResult(200, emptyList(), "{}".toByteArray()) }; override fun put(url: String, token: String?, body: ByteArray) = HttpResult(200, emptyList(), "{}".toByteArray()); override fun delete(url: String, token: String?) = HttpResult(200, emptyList(), "{}".toByteArray())
    }
    @Test fun staleCallbackAndCrossAccountTokenBindingIsolation() {
        val store = SecureSessionStore(context); store.clearAll(); val origin = "http://127.0.0.1:1"
        val uidA = "a".repeat(26); val uidB = "b".repeat(26)
        store.save(StoredSession("keyA", origin, uidA, "token-A-secret")); store.save(StoredSession("keyB", origin, uidB, "token-B-secret")); assertEquals("keyB", store.active()?.storageKey) // global active session is B while A's bridge is built
        val ft = RecordingTransport()
        val st = LiteAppState(context, allowInsecureLocal = true, msgTransport = ft).also { state = it }
        st.setForeground(false); st.startWorkspace("keyA", uidA, "userA")
        assertEquals("channels", st.screen); assertTrue(ft.tokens.isNotEmpty())
        assertTrue("A bridge must only use A's bound token", ft.tokens.all { it == "token-A-secret" })
        val mA = st.msg!!; st.startWorkspace("keyB", uidB, "userB"); val mB = st.msg!!
        assertTrue(mB !== mA); assertEquals("channels", st.screen)
        st.handleRemoteSessionEnded(expected = mA); assertEquals("channels", st.screen); assertTrue(st.msg === mB); assertNull(st.statusBanner); assertEquals("token-B-secret", store.active()?.token); assertNotNull(store.load("keyA"))
        st.handleRemoteSessionEnded(expected = mB) // current session's callback still tears down B
        assertEquals("login", st.screen); assertNull(st.msg); assertNotNull(st.statusBanner)
    }
    @Test fun offlineSafeCleartextRejectionOfflineRestoreAndOfflineLogoutDisclosure() {
        val store = SecureSessionStore(context); store.clearAll()
        val st = LiteAppState(context, allowInsecureLocal = true).also { state = it }
        st.loginPassword("http://public.example.com", "user", "pw-must-not-leak-123")
        assertEquals("login", st.screen); assertNull(store.active()); assertNotNull(st.statusBanner); assertFalse(st.statusBanner!!.contains("pw-must-not-leak-123"))
        store.save(StoredSession("ns_offline_test", "http://127.0.0.1:1", "u1", "offline-fake-token")); st.tryRestore()
        assertTrue(st.offline && st.hasOfflineSavedSession); assertEquals("login", st.screen); st.logout()
        assertFalse(st.hasOfflineSavedSession); assertNull(store.active()); assertTrue(st.offlineNotice.orEmpty().contains("Signed out locally"))
    }
    @Test fun messagingUnauthorizedEndsSessionAndWipesToken() {
        val store = SecureSessionStore(context); store.clearAll(); val uid = normalizeId("a".repeat(26)); store.save(StoredSession("key401", "http://127.0.0.1:1", uid, "tok-401")); val machine = FfiSessionMachine()
        val ah = object : AuthTransport { override fun post(u: String, t: String?, b: ByteArray, m: Int) = HttpResult(200, emptyList(), ByteArray(0)); override fun get(u: String, t: String?, m: Int) = HttpResult(200, emptyList(), """{"id":"$uid","username":"userA"}""".toByteArray()) }
        val auth = AuthSessionController(context, machine = machine, store = store, http = ah, allowInsecureLocal = true); assertTrue(auth.restore() is RestoreOutcome.Restored)
        val t401 = object : MessagingTransport { override fun get(u: String, t: String?) = HttpResult(401, emptyList(), ByteArray(0)); override fun post(u: String, t: String?, b: ByteArray) = HttpResult(401, emptyList(), ByteArray(0)); override fun put(u: String, t: String?, b: ByteArray) = HttpResult(401, emptyList(), ByteArray(0)); override fun delete(u: String, t: String?) = HttpResult(401, emptyList(), ByteArray(0)) }
        val st = LiteAppState(context, machine = machine, auth = auth, store = store, allowInsecureLocal = true, msgTransport = t401).also { state = it }; st.setForeground(false); st.startWorkspace("key401", uid, "userA"); assertEquals("login", st.screen); assertNull(st.msg); assertNull(store.load("key401")); assertNotNull(st.statusBanner)
    }
    @Test fun handleRemoteSessionEndedWipesTokenBeforePushListener() {
        val store = SecureSessionStore(context); store.clearAll(); val uid = normalizeId("c".repeat(26))
        store.save(StoredSession("keyEndOrder", "http://127.0.0.1:1", uid, "tok-end-order")); val machine = FfiSessionMachine()
        val ah = object : AuthTransport { override fun post(u: String, t: String?, b: ByteArray, m: Int) = HttpResult(200, emptyList(), ByteArray(0)); override fun get(u: String, t: String?, m: Int) = HttpResult(200, emptyList(), "{\"id\":\"$uid\",\"username\":\"userA\"}".toByteArray()) }
        val auth = AuthSessionController(context, machine = machine, store = store, http = ah, allowInsecureLocal = true); assertTrue(auth.restore() is RestoreOutcome.Restored)
        val st = LiteAppState(context, machine = machine, auth = auth, store = store, allowInsecureLocal = true, msgTransport = RecordingTransport()).also { state = it }
        st.setForeground(false); st.startWorkspace("keyEndOrder", uid, "userA"); assertEquals("channels", st.screen)
        val latch = java.util.concurrent.CountDownLatch(1)
        val tokenSeenByListener = java.util.concurrent.atomic.AtomicReference<String?>("sentinel")
        val sessionSeenByListener = java.util.concurrent.atomic.AtomicReference<StoredSession?>(null)
        st.sessionEndingListener = { old ->
            sessionSeenByListener.set(old)
            tokenSeenByListener.set(runCatching { store.active()?.token }.getOrNull())
            latch.countDown()
        }
        st.handleRemoteSessionEnded(expected = st.msg)
        assertTrue(latch.await(3, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals("login", st.screen); assertNull(store.active()); assertNull(tokenSeenByListener.get())
        assertEquals("tok-end-order", sessionSeenByListener.get()?.token)
    }
    @Test fun dmOpenChannelMarksViewedWithoutTeam() {
        val store = SecureSessionStore(context); store.clearAll(); val origin = "http://127.0.0.1:1"; val uid = normalizeId("a".repeat(26)); val dmId = normalizeId("d".repeat(26))
        store.save(StoredSession("keyDM", origin, uid, "tok-dm")); val ft = RecordingTransport()
        val st = LiteAppState(context, allowInsecureLocal = true, msgTransport = ft).also { state = it }; st.setForeground(false); st.startWorkspace("keyDM", uid, "userA")
        st.openChannel(ChannelRecord(dmId, "", "D", "", "dm-user", "", "", 0L)); assertEquals("messages", st.screen); assertTrue(ft.posts.any { it.first.endsWith("/api/v4/channels/members/me/view") && it.second.getString("channel_id") == dmId })
    }
    @Test fun liveAppStateFullJourney() {
        val base = liveBase(); val chId = arg("LITE_LIVE_CHANNEL_ID"); val store = SecureSessionStore(context)
        val st = LiteAppState(context, allowInsecureLocal = true).also { state = it }
        st.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        assertEquals(st.statusBanner, "channels", st.screen); assertTrue(st.channels.isNotEmpty()); assertTrue(st.username.isNotBlank())
        val ch = st.channels.firstOrNull { it.id == chId } ?: st.channels.first()
        st.openChannel(ch); assertEquals("messages", st.screen)
        val tokenA = store.active()!!.token; val tokenB = tokenFor(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val marker = "appstate-${UUID.randomUUID()}"; val sent = "$marker-hello"; val edited = "$marker-edited"; st.send(sent)
        val item = st.messages.firstOrNull { it.text == sent && it.sendState == "sent" }
        assertNotNull("sent message missing from state snapshot", item); assertEquals(1, st.messages.count { it.text == sent })
        assertTrue(posts(base, tokenB, ch.id).any { it.message == sent })
        st.edit(item!!, edited); assertTrue(st.messages.any { it.text == edited }); assertTrue(posts(base, tokenB, ch.id).any { it.message == edited })
        st.delete(st.messages.first { it.id == item.id }); assertTrue(st.messages.none { it.id == item.id }); assertTrue(posts(base, tokenB, ch.id).none { it.message == edited })
        val peerLive = "$marker-from-b"
        val createBody = JSONObject().put("channel_id", ch.id).put("message", peerLive).put("client_msg_id", UUID.randomUUID().toString()).toString().toByteArray()
        assertTrue(http.postJson("$base/api/v4/posts", tokenB, createBody).status in 200..299)
        assertTrue("live WS post from peer did not reach state", waitUntil(10_000) { st.messages.any { it.text == peerLive } })
        st.loadOlder(); assertEquals("messages", st.screen); st.setForeground(false); Thread.sleep(400); st.setForeground(true)
        val afterResume = "$marker-resumed"; st.send(afterResume)
        assertEquals(1, st.messages.count { it.text == afterResume && it.sendState == "sent" })
        assertTrue(waitUntil(10_000) { posts(base, tokenB, ch.id).count { it.message == afterResume } == 1 })
        st.logout(); assertEquals("login", st.screen); assertNull(store.active()); assertEquals(401, http.get("$base/api/v4/users/me", tokenA, 65536).status)
    }
    @Test fun liveRemoteRevocationReturnsToLoginAndClearsCaches() {
        val base = liveBase(); val st = LiteAppState(context, allowInsecureLocal = true).also { state = it }
        st.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A")); assertEquals(st.statusBanner, "channels", st.screen)
        st.openChannel(st.channels.first { it.teamId.isNotEmpty() }); assertEquals("messages", st.screen); assertTrue(st.channels.isNotEmpty())
        val tokenA1 = SecureSessionStore(context).active()!!.token; val tokenA2 = tokenFor(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        try {
            val sid = JSONObject(String(Base64.getUrlDecoder().decode(tokenA1.split(".")[1]), Charsets.UTF_8)).getString("sid")
            val r = http.postJson("$base/api/v4/users/me/sessions/revoke", tokenA2, JSONObject().put("session_id", sid).toString().toByteArray(), 65536)
            assertEquals(200, r.status); assertTrue("revocation did not return state to login", waitUntil(20_000) { st.screen == "login" })
            assertNotNull(st.statusBanner); assertNull(SecureSessionStore(context).active()); assertTrue(st.channels.isEmpty() && st.messages.isEmpty())
            assertEquals(401, http.get("$base/api/v4/users/me", tokenA1, 65536).status)
        } finally { http.postJson("$base/api/v4/users/logout", tokenA2, ByteArray(0)) }
    }
    @Test fun fileSendRetryReusesClientMsgIdWithServerDedupeAndCrossChannelRefused() {
        val server = mockwebserver3.MockWebServer()
        server.start()
        val uid = normalizeId("a".repeat(26))
        val chA = normalizeId("c".repeat(26))
        val chB = normalizeId("d".repeat(26))
        val fileId = normalizeId("f".repeat(26))
        val fileBody = ByteArray(4) { 1 }
        val postsByKey = java.util.concurrent.ConcurrentHashMap<String, JSONObject>()
        val postAttempts = java.util.Collections.synchronizedList(mutableListOf<Pair<String, String>>())
        val uploadedChannel = java.util.Collections.synchronizedList(mutableListOf<String?>())
        server.dispatcher = object : mockwebserver3.Dispatcher() {
            override fun dispatch(request: mockwebserver3.RecordedRequest): mockwebserver3.MockResponse {
                val path = request.url?.encodedPath.orEmpty()
                if (path == "/api/v4/posts" && request.method == "POST") {
                    val json = JSONObject(request.body!!.utf8())
                    val key = json.getString("client_msg_id")
                    postAttempts.add(key to json.getString("message"))
                    val existing = postsByKey[key]
                    if (existing != null) {
                        return mockwebserver3.MockResponse.Builder().code(201).body(existing.toString()).build()
                    }
                    val pid = if (postsByKey.isEmpty()) advId('h') else advId('u')
                    val created = advPost(pid, chA, uid, message = json.getString("message"), files = listOf(fileId))
                    postsByKey[key] = created
                    return mockwebserver3.MockResponse.Builder().code(503).body("busy after store").build()
                }
                if (path == "/api/v4/files" && request.method == "POST") {
                    uploadedChannel.add(request.url?.queryParameter("channel_id"))
                    val info = advFileInfo(fileId, uid, uploadedChannel.last() ?: chA, "a.txt", "txt", "text/plain", fileBody.size.toLong())
                    return mockwebserver3.MockResponse.Builder().code(201).body("""{"file_infos":[$info],"client_ids":[]}""").build()
                }
                if (path == "/api/v4/config/client") {
                    return mockwebserver3.MockResponse.Builder().code(200).body(advCaps()).build()
                }
                if (path.contains("/posts")) {
                    return mockwebserver3.MockResponse.Builder().code(200).body("""{"order":[],"posts":{}}""").build()
                }
                return mockwebserver3.MockResponse.Builder().code(200).body("[]").build()
            }
        }
        try {
            val origin = server.url("/").toString().trimEnd('/')
            val store = SecureSessionStore(context)
            store.save(StoredSession("keyFileRetry", origin, uid, "tok-file-retry"))
            val st = LiteAppState(context, allowInsecureLocal = true).also { state = it }
            st.setForeground(false)
            st.startWorkspace("keyFileRetry", uid, "user")
            st.advanced!!.loadCapabilities()

            st.activeChannelId = chA
            assertFalse(st.send("hello files", listOf(fileId)))
            assertEquals("Send failed — tap Send to retry with same message ID", st.statusBanner)
            assertTrue("retry send failed: attempts=${postAttempts.size} posts=${postsByKey.size} screen=${st.screen} banner=${st.statusBanner}", st.send("hello files", listOf(fileId)))
            assertNull(st.statusBanner)
            assertEquals(2, postAttempts.size)
            assertEquals("unchanged retry must reuse identical client_msg_id", postAttempts[0].first, postAttempts[1].first)
            assertEquals(1, postsByKey.size)
            assertEquals("retrying deduped key must not create second server post", 1, postsByKey.size)

            assertFalse(st.send("hello files edited", listOf(fileId)))
            assertEquals(3, postAttempts.size)
            assertNotEquals(postAttempts[0].first, postAttempts[2].first)
            st.activeChannelId = chB
            // Upload in channel A directly to populate fileInfosById, then attempt send in B:
            val adv = st.advanced!!
            val item = adv.stageAttachment("a.txt", fileBody.size.toLong()) { java.io.ByteArrayInputStream(fileBody) }
            assertNotNull(adv.startAttachmentUpload(item, chA))
            val postCountBefore = postAttempts.size
            assertFalse("cross-channel attachment must be refused", st.send("leak", listOf(fileId)))
            assertTrue(st.statusBanner.orEmpty().contains("another channel"))
            assertEquals(postCountBefore, postAttempts.size)
        } finally {
            runCatching { server.close() }
            SecureSessionStore(context).clearAll()
        }
    }
}
