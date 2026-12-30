package io.rustchat.lite.android

import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.UUID
import org.junit.Assert.*
import org.junit.Assume
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.canonicalServerOrigin

@RunWith(AndroidJUnit4::class)
class LiveAuthBackendTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val direct = BoundedHttpClient()
    private fun arg(name: String) = InstrumentationRegistry.getArguments().getString(name).orEmpty()

    private fun live(): String {
        val names = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        Assume.assumeTrue(names.all { arg(it).isNotBlank() })
        return canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
    }

    private fun controller(store: SecureSessionStore) =
        AuthSessionController(context, store = store, allowInsecureLocal = true)

    private fun meStatus(base: String, token: String) = direct.get("$base/api/v4/users/me", token, 65536).status

    private fun expectAuth(block: () -> Unit): AuthSessionException =
        try { block(); throw AssertionError("expected AuthSessionException") } catch (e: AuthSessionException) { e }

    @Test
    fun livePasswordLoginRestoreOnlineLogoutAndRevokesOnServer() {
        val base = live(); val store = SecureSessionStore(context); store.clearAll()
        try {
            val c = controller(store)
            val user = arg("LITE_LIVE_USER_A"); val pass = arg("LITE_LIVE_PASS_A")
            val login = c.loginPassword(base, user, pass)
            assertEquals(26, login.userId.length); assertTrue(login.username.isNotEmpty())
            val token = store.active()!!.token
            val fresh = controller(store)
            val restored = fresh.restore()
            assertTrue(restored is RestoreOutcome.Restored)
            assertEquals(login.userId, (restored as RestoreOutcome.Restored).userId)
            val out = fresh.logout()
            assertTrue(out.localCleared && out.serverRevocationConfirmed)
            assertNull(SecureSessionStore(context).active()); assertFalse(fresh.isActive())
            assertEquals(401, meStatus(base, token))
            val wrong = "wrong-${UUID.randomUUID()}"
            val e = expectAuth { c.loginPassword(base, user, wrong) }
            assertEquals("unauthorized", e.kind)
            assertFalse(e.message.orEmpty().contains(wrong) || e.toString().contains(wrong) || e.toString().contains(token))
            assertNull(store.active())
        } finally { store.clearAll() }
    }

    @Test
    fun liveLogoutAllRevokesBothSessionsAndPreservesOtherAccount() {
        val base = live(); val store = SecureSessionStore(context); store.clearAll()
        try {
            val c1 = controller(store); val cB = controller(store)
            c1.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
            val token1 = store.active()!!.token; val keyA = store.active()!!.storageKey
            cB.loginPassword(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
            val tokenB = store.active()!!.token; val keyB = store.active()!!.storageKey
            assertTrue(tokenB.isNotEmpty() && store.active()!!.userId != c1.currentUserId())
            c1.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
            val token2 = store.active()!!.token
            assertEquals(200, meStatus(base, token1)); assertEquals(200, meStatus(base, token2)); assertEquals(200, meStatus(base, tokenB))
            val out = c1.revokeAllAndLogout()
            assertTrue(out.localCleared && out.serverRevocationConfirmed)
            assertEquals(401, meStatus(base, token1)); assertEquals(401, meStatus(base, token2))
            assertEquals(200, meStatus(base, tokenB))
            assertNull(store.load(keyA)); assertEquals(tokenB, store.load(keyB)?.token)
        } finally { store.clearAll() }
    }

    @Test
    fun offlineLogoutPhase1Login() {
        val base = live(); val store = SecureSessionStore(context); store.clearAll()
        val c = controller(store)
        val res = c.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        assertTrue(c.isActive()); assertEquals(res.userId, store.active()?.userId); assertNotNull(store.load(res.storageKey))
        Log.i("LiteAuthE2E", "offline_phase1_ready")
    }

    @Test
    fun offlineLogoutPhase2OfflineAndRecovery() {
        live(); val store = SecureSessionStore(context)
        val prior = store.active() ?: throw AssertionError("phase1 persisted session missing")
        val c = controller(store)
        assertEquals(RestoreOutcome.OfflineCredentialsKept, c.restore())
        assertFalse(c.isActive()); assertEquals(prior.token, store.load(prior.storageKey)?.token)
        val out = c.logout()
        assertTrue(out.localCleared && !out.serverRevocationConfirmed)
        assertNull(SecureSessionStore(context).active()); assertFalse(c.hasPersistedSession())
        val xml = File(context.filesDir.parent, "shared_prefs/lite_session_keystore_v1.xml").readText()
        assertFalse(xml.contains(prior.token))
        Log.i("LiteAuthE2E", "offline_phase2_done")
    }

    @Test
    fun offlineLogoutPhase3OnlineRecoveryWorks() {
        val base = live(); val store = SecureSessionStore(context)
        try {
            val c = controller(store)
            val res = c.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
            assertTrue(c.isActive()); assertEquals(res.userId, store.active()?.userId)
            val out = c.logout()
            assertTrue(out.localCleared && out.serverRevocationConfirmed)
            assertNull(SecureSessionStore(context).active())
        } finally { store.clearAll() }
    }
}
