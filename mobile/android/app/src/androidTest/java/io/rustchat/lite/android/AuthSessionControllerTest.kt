package io.rustchat.lite.android
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.net.ConnectException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
@RunWith(AndroidJUnit4::class)
class AuthSessionControllerTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val store = SecureSessionStore(context)
    private val idA = "q5ozsccp1jyotk5sg8izac69cc"; private val idB = "6ri3pmiusb8wfk44gpicmqb9oc"
    private val origin = "https://chat.example.com"; private val passA = String(byteArrayOf(0x75, 0x6e, 0x69, 0x74, 0x2d, 0x70, 0x61, 0x73, 0x73, 0x2d, 0x6d, 0x61, 0x72, 0x6b, 0x65, 0x72, 0x2d, 0x61, 0x2d, 0x37, 0x66, 0x33, 0x63))
    private class FakeTransport : AuthTransport {
        var postImpl: (String, String?, ByteArray) -> HttpResult = { _, _, _ -> throw AssertionError("unexpected post") }
        var getImpl: (String, String?, Int) -> HttpResult = { _, _, _ -> throw AssertionError("unexpected get") }
        var calls = 0
        override fun post(url: String, token: String?, body: ByteArray, maxBytes: Int): HttpResult { calls++; return postImpl(url, token, body) }
        override fun get(url: String, token: String?, maxBytes: Int): HttpResult = getImpl(url, token, maxBytes)
    }
    @Before fun setUp() = store.clearAll()
    @After fun tearDown() = store.clearAll()
    private fun okUser(id: String, name: String, tok: String, header: String = tok) =
        HttpResult(200, listOf("Token" to header), "{\"id\":\"$id\",\"username\":\"$name\"}".toByteArray())
    private fun expectAuth(block: () -> Unit): AuthSessionException =
        try { block(); throw AssertionError("expected AuthSessionException") } catch (e: AuthSessionException) { e }
    private fun gen(c: AuthSessionController) = c.machine.snapshot().generation
    @Test
    fun loginPasswordHappyPathPersistsTokenAndRedactsStrings() {
        val fake = FakeTransport(); val tok = "fixture-jwt-happy-9a8b7c"
        fake.postImpl = { _, _, _ -> okUser(idA, "alice", tok) }; val c = AuthSessionController(context, store = store, http = fake); val res = c.loginPassword(origin, "alice", passA)
        assertTrue(c.isActive()); assertEquals(idA, c.currentUserId()); assertEquals(res.userId, idA); assertEquals("alice", res.username)
        assertEquals(tok, store.load(res.storageKey)?.token); assertTrue(c.hasPersistedSession())
        assertFalse(res.toString().contains(tok)); assertFalse(store.active().toString().contains(tok))
    }
    @Test
    fun staleLoginRaceCannotClobberNewerAccountOrLeakToken() {
        val fake = FakeTransport(); val entered = CountDownLatch(1); val release = CountDownLatch(1)
        val tokA = "fixture-jwt-stale-A-112233"; val tokB = "fixture-jwt-live-B-445566"
        fake.postImpl = { _, _, body ->
            if (String(body).contains("\"login_id\":\"alice\"")) { entered.countDown(); release.await(5, TimeUnit.SECONDS); okUser(idA, "alice", tokA) }
            else okUser(idB, "bob", tokB)
        }
        val c = AuthSessionController(context, store = store, http = fake); val err = AtomicReference<AuthSessionException?>()
        val t = Thread { try { c.loginPassword(origin, "alice", passA) } catch (e: AuthSessionException) { err.set(e) } }
        t.start(); assertTrue(entered.await(5, TimeUnit.SECONDS)); val b = c.loginPassword(origin, "bob", String(byteArrayOf(0x75, 0x6e, 0x69, 0x74, 0x2d, 0x70, 0x61, 0x73, 0x73, 0x2d, 0x62, 0x2d, 0x38, 0x64, 0x32, 0x65))); release.countDown(); t.join(5000)
        assertFalse(t.isAlive); assertEquals("cancelled", err.get()?.kind)
        assertFalse(err.get().toString().contains(tokA) || err.get().toString().contains(passA))
        assertEquals(idB, store.active()?.userId); assertEquals(tokB, store.load(b.storageKey)?.token)
        assertEquals(listOf(b.storageKey), store.listNamespaces()); assertTrue(c.isActive()); assertEquals(idB, c.currentUserId())
    }
    @Test
    fun restoreOfflineKeepsTokenThen401OrMismatchWipesIt() {
        val fake = FakeTransport(); val tok = "fixture-jwt-restore-778899"; var invalidated = 0
        fake.postImpl = { _, _, _ -> okUser(idA, "alice", tok) }
        val c1 = AuthSessionController(context, store = store, http = fake, onSessionInvalidated = { invalidated++ }); c1.loginPassword(origin, "alice", passA)
        val key = store.active()!!.storageKey; val c2 = AuthSessionController(context, store = store, http = fake, onSessionInvalidated = { invalidated++ })
        fake.getImpl = { _, _, _ -> throw ConnectException("offline") }
        assertEquals(RestoreOutcome.OfflineCredentialsKept, c2.restore())
        assertTrue(c1.isActive()); assertFalse(c2.isActive()); assertEquals(tok, store.load(key)?.token)
        fake.getImpl = { _, _, _ -> HttpResult(503, emptyList(), ByteArray(0)) }; assertEquals(RestoreOutcome.OfflineCredentialsKept, c2.restore()); assertEquals(tok, store.load(key)?.token)
        fake.getImpl = { _, _, _ -> okUser(idB, "bob", "other-tok") }
        assertEquals(RestoreOutcome.None, c2.restore()); assertNull(store.load(key)); assertEquals(1, invalidated)
        c1.loginPassword(origin, "alice", passA); assertTrue(c1.isActive())
        fake.getImpl = { _, _, _ -> HttpResult(401, emptyList(), ByteArray(0)) }
        assertEquals(RestoreOutcome.None, c1.restore()); assertNull(store.load(key)); assertFalse(c1.isActive()); assertEquals(2, invalidated)
    }
    @Test
    fun onlineOfflineAndRevokeAllLogoutAlwaysClearLocalTruthfully() {
        val fake = FakeTransport(); val tok = "fixture-jwt-logout-abcdef"; var lastUrl = ""; var lastToken: String? = null
        fake.postImpl = { url, t, _ ->
            lastUrl = url; lastToken = t
            if (url.endsWith("/users/login")) okUser(idA, "alice", tok) else HttpResult(200, emptyList(), "{}".toByteArray())
        }
        val c = AuthSessionController(context, store = store, http = fake); c.loginPassword(origin, "alice", passA)
        assertEquals(LogoutResult(true, true), c.logout()); assertEquals("$origin/api/v4/users/logout", lastUrl)
        assertEquals(tok, lastToken); assertNull(store.active()); assertFalse(c.isActive()); c.loginPassword(origin, "alice", passA)
        fake.postImpl = { url, _, _ -> if (url.endsWith("/users/login")) okUser(idA, "alice", tok) else throw ConnectException("offline") }
        val offline = c.logout(); assertTrue(offline.localCleared && !offline.serverRevocationConfirmed); assertNull(store.active()); assertFalse(c.isActive())
        fake.postImpl = { url, _, _ -> lastUrl = url; if (url.endsWith("/users/login")) okUser(idA, "alice", tok) else HttpResult(200, emptyList(), ByteArray(0)) }
        c.loginPassword(origin, "alice", passA); assertEquals(LogoutResult(true, true), c.revokeAllAndLogout())
        assertTrue(lastUrl.endsWith("/api/v4/users/sessions/revoke/all")); assertNull(store.active())
    }
    @Test
    fun unauthorizedAndTerminalWsCloseWipeTokenWhileTransientCloseKeepsIt() {
        val fake = FakeTransport(); var invalidated = 0; fake.postImpl = { _, _, _ -> okUser(idA, "alice", "fixture-jwt-inval-9988") }
        val c = AuthSessionController(context, store = store, http = fake, onSessionInvalidated = { invalidated++ })
        val r = c.loginPassword(origin, "alice", passA)
        c.onHttpUnauthorized(); assertNull(store.load(r.storageKey)); assertEquals(1, invalidated); assertFalse(c.isActive()); c.loginPassword(origin, "alice", passA)
        c.onWsClosed(1006, gen(c)); assertNotNull(store.load(r.storageKey)); assertTrue(c.isActive()); assertEquals(1, invalidated)
        c.onWsClosed(4001, generation = gen(c) - 1); assertNotNull(store.load(r.storageKey))
        c.onWsClosed(4001, gen(c)); assertNull(store.load(r.storageKey)); assertEquals(2, invalidated); assertFalse(c.isActive())
    }
    @Test
    fun insecurePublicHttpRejectedBeforeHttpAndMalformedTokenCancelsCleanly() {
        val fake = FakeTransport(); val strict = AuthSessionController(context, store = store, http = fake) // default allowInsecureLocal = false
        val e1 = expectAuth { strict.loginPassword("http://public.example.com", "alice", passA) }
        assertEquals("invalid_request", e1.kind); assertEquals(0, fake.calls)
        expectAuth { strict.loginPassword("http://10.0.2.2:18065", "alice", passA) }; assertEquals(0, fake.calls); assertNull(store.active())
        fake.postImpl = { _, _, _ -> okUser(idA, "alice", "x", header = "Bearer bad-embedded-space") }
        val e2 = expectAuth { AuthSessionController(context, store = store, http = fake).loginPassword(origin, "alice", passA) }
        assertEquals("malformed_response", e2.kind); assertFalse(e2.toString().contains("bad-embedded-space")); assertNull(store.active())
    }
    @Test
    fun unboundAndStaleInvalidationNeverWipeUnrelatedOrNewerTokens() {
        store.save(StoredSession("k-b", origin, idB, "tok-b-other-account")); var invalidated = 0
        val unbound = AuthSessionController(context, store = store, http = FakeTransport(), onSessionInvalidated = { invalidated++ }); unbound.onHttpUnauthorized()
        unbound.onWsClosed(4001, gen(unbound))
        assertEquals("tok-b-other-account", store.load("k-b")?.token); assertEquals(0, invalidated)
        val fake = FakeTransport().apply { postImpl = { _, _, _ -> okUser(idA, "alice", "tok-a-old") } }
        val c1 = AuthSessionController(context, store = store, http = fake); val key = c1.loginPassword(origin, "alice", passA).storageKey
        store.save(StoredSession(key, origin, idA, "tok-a-newer")); c1.onHttpUnauthorized()
        assertEquals("tok-a-newer", store.load(key)?.token)
    }
    @Test
    fun staleLogoutRevokesOwnTokenOnlyAndKeepsNewerStoredToken() {
        var logoutToken: String? = null
        val fake = FakeTransport().apply {
            postImpl = { url, t, _ ->
                if (url.endsWith("/users/login")) okUser(idA, "alice", "tok-c1") else { logoutToken = t; HttpResult(200, emptyList(), ByteArray(0)) }
            }
        }
        val c1 = AuthSessionController(context, store = store, http = fake); val key = c1.loginPassword(origin, "alice", passA).storageKey
        store.save(StoredSession(key, origin, idA, "tok-c2-new")); val out = c1.logout(); assertTrue(out.localCleared && out.serverRevocationConfirmed)
        assertEquals("tok-c1", logoutToken); assertEquals("tok-c2-new", store.active()?.token); assertFalse(c1.isActive()) }
    @Test fun storeFailureDuringLogoutStillClearsMachine() {
        val fake = FakeTransport().apply { postImpl = { _, _, _ -> okUser(idA, "alice", "tok-store-err") } }
        val c = AuthSessionController(context, store = store, http = fake); c.loginPassword(origin, "alice", passA)
        fake.postImpl = { _, _, _ -> context.getSharedPreferences("lite_session_keystore_v1", 0).edit().putString("envelope", "broken").commit(); HttpResult(200, emptyList(), ByteArray(0)) }
        val out = c.logout(); assertFalse(out.localCleared); assertFalse(c.isActive())
    }
    @Test fun ssoFallbackWipesMatchingUserTokenOnly() {
        store.save(StoredSession("k-sso", origin, idA, "sso-tok-a")); val c = AuthSessionController(context, store = store, http = FakeTransport())
        c.machine.restoreVerified(canonicalServerOrigin(origin, false), idA, false); c.onHttpUnauthorized(); assertNull(store.load("k-sso")); assertFalse(c.isActive())
        store.save(StoredSession("k-sso", origin, idB, "sso-tok-b")); c.machine.restoreVerified(canonicalServerOrigin(origin, false), idA, false)
        c.onHttpUnauthorized(); assertEquals("sso-tok-b", store.load("k-sso")?.token)
    }
}
