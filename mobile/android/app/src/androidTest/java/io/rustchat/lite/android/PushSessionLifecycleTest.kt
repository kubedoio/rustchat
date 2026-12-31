package io.rustchat.lite.android

import android.content.Intent
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.IOException
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.FfiSessionMachine
import uniffi.rustchat_lite_ffi.normalizeId

@RunWith(AndroidJUnit4::class)
class PushSessionLifecycleTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val uidA = normalizeId("a".repeat(26))
    private val uidB = normalizeId("b".repeat(26))
    private val origin = "http://127.0.0.1:1"
    private fun nsKey(uid: String = uidA) = "lite:v1:${uniffi.rustchat_lite_ffi.canonicalServerOrigin(origin, true)}|$uid"
    private val states = mutableListOf<LiteAppState>()

    @After fun tearDown() {
        states.forEach { runCatching { it.close() } }
        states.clear()
        runCatching { SecureSessionStore(context).clearAll() }
    }

    private class FakeAuthHttp(
        var getBehavior: (String, String?) -> HttpResult,
        var postBehavior: (String, String?) -> HttpResult = { _, _ -> HttpResult(200, emptyList(), "{}".toByteArray()) },
    ) : AuthTransport {
        override fun post(url: String, token: String?, body: ByteArray, maxBytes: Int) = postBehavior(url, token)
        override fun get(url: String, token: String?, maxBytes: Int) = getBehavior(url, token)
    }

    private val fakeMsgTransport = object : MessagingTransport {
        override fun get(url: String, token: String?) =
            HttpResult(200, emptyList(), (if (url.contains("/posts")) "{\"order\":[],\"posts\":{}}" else "[]").toByteArray())
        override fun post(url: String, token: String?, body: ByteArray) = HttpResult(200, emptyList(), "{}".toByteArray())
        override fun put(url: String, token: String?, body: ByteArray) = HttpResult(200, emptyList(), "{}".toByteArray())
        override fun delete(url: String, token: String?) = HttpResult(200, emptyList(), "{}".toByteArray())
    }

    private fun makeState(authHttp: FakeAuthHttp): Pair<LiteAppState, SecureSessionStore> {
        val store = SecureSessionStore(context)
        store.clearAll()
        val machine = FfiSessionMachine()
        val auth = AuthSessionController(context, machine = machine, store = store, http = authHttp, allowInsecureLocal = true)
        val st = LiteAppState(
            context, machine = machine, allowInsecureLocal = true, store = store,
            auth = auth, msgTransport = fakeMsgTransport,
        )
        st.setForeground(false)
        states.add(st)
        return st to store
    }

    @Test
    fun l3l4UnauthorizedRestoreClearsPendingRefAndPassesPreWipeSessionToListener() {
        val ah = FakeAuthHttp(getBehavior = { _, _ -> HttpResult(401, emptyList(), ByteArray(0)) })
        val (st, store) = makeState(ah)
        store.save(StoredSession(nsKey(), origin, uidA, "tokA-secret"))
        st.pendingPushTargetRef.value = "coldStartRef12345678"
        val ended = mutableListOf<StoredSession?>()
        st.sessionEndingListener = { ended.add(it) }

        st.tryRestore()

        assertEquals("login", st.screen)
        assertNull(st.pendingPushTargetRef.value)
        assertNull(store.active())
        assertEquals(1, ended.size)
        assertEquals("tokA-secret", ended.first()?.token)
        assertEquals(nsKey(), ended.first()?.storageKey)
    }

    @Test
    fun l3SuccessfulRestoreKeepsColdStartPendingRefForRouting() {
        val userJson = JSONObject().put("id", uidA).put("username", "userA").toString().toByteArray()
        val ah = FakeAuthHttp(getBehavior = { _, _ -> HttpResult(200, emptyList(), userJson) })
        val (st, store) = makeState(ah)
        store.save(StoredSession(nsKey(), origin, uidA, "tokA-secret"))
        st.pendingPushTargetRef.value = "coldStartRefKeep12345"
        val ended = mutableListOf<StoredSession?>()
        st.sessionEndingListener = { ended.add(it) }

        st.tryRestore()

        assertEquals("channels", st.screen)
        assertTrue(st.workspaceReady)
        assertEquals("coldStartRefKeep12345", st.pendingPushTargetRef.value)
        assertTrue(ended.isEmpty())
    }

    @Test
    fun l4OfflineKeptAccountSwitchToNewLoginDetachesPriorStoredSession() {
        val ah = FakeAuthHttp(
            getBehavior = { _, _ -> throw IOException("offline") },
            postBehavior = { url, _ ->
                assertTrue(url.endsWith("/api/v4/users/login"))
                HttpResult(200, listOf("Token" to "tokB-secret"), JSONObject().put("id", uidB).put("username", "userB").toString().toByteArray())
            },
        )
        val (st, store) = makeState(ah)
        store.save(StoredSession(nsKey(), origin, uidA, "tokA-secret"))
        st.tryRestore()
        assertTrue(st.hasOfflineSavedSession)
        assertEquals("login", st.screen)

        st.pendingPushTargetRef.value = "leftoverFromAccountA"
        val ended = mutableListOf<StoredSession?>()
        st.sessionEndingListener = { ended.add(it) }
        st.loginPassword(origin, "userB", "password-for-user-b")

        assertEquals("channels", st.screen)
        assertEquals(uidB, st.currentUserId)
        assertNull(st.pendingPushTargetRef.value)
        assertTrue(ended.isNotEmpty())
        assertTrue(ended.any { it?.storageKey == nsKey() && it.token == "tokA-secret" })
        assertEquals("tokB-secret", store.active()?.token)
    }

    @Test
    fun l5RemoteSessionEndWipesTokenBeforeListenerAndClearsPendingRef() {
        val userJson = JSONObject().put("id", uidA).put("username", "userA").toString().toByteArray()
        val ah = FakeAuthHttp(getBehavior = { _, _ -> HttpResult(200, emptyList(), userJson) })
        val (st, store) = makeState(ah)
        store.save(StoredSession(nsKey(), origin, uidA, "tok-live-1"))
        st.tryRestore()
        assertEquals("channels", st.screen)
        st.pendingPushTargetRef.value = "pendingAtRemoteEnd1234"

        var tokenSeenInStoreAtCallback: String? = "sentinel-not-called"
        var oldTokenPassedToListener: String? = null
        val latch = java.util.concurrent.CountDownLatch(1)
        st.sessionEndingListener = { old ->
            tokenSeenInStoreAtCallback = store.active()?.token
            oldTokenPassedToListener = old?.token
            latch.countDown()
        }
        st.handleRemoteSessionEnded(st.msg)

        assertTrue(latch.await(3, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals("login", st.screen)
        assertNull(tokenSeenInStoreAtCallback)
        assertEquals("tok-live-1", oldTokenPassedToListener)
        assertNull(st.pendingPushTargetRef.value)
        assertNull(store.active())
    }

    @Test
    fun nitHostileNonStringExtraDoesNotCrashAndStringExtraConsumedOnce() {
        val hostile = Intent().putExtra("target_ref", 12345)
        val v = consumePushTargetExtra(hostile) // must not throw ClassCastException
        assertNull(v)

        val ok = Intent().putExtra("target_ref", "goodRef1234567890")
        assertEquals("goodRef1234567890", consumePushTargetExtra(ok))
        assertFalse(ok.hasExtra("target_ref"))
        assertNull(consumePushTargetExtra(ok)) // consume-once
    }
}
