package io.rustchat.lite.android
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.net.URLEncoder
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiSessionMachine
import uniffi.rustchat_lite_ffi.authPkceValid
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
@RunWith(AndroidJUnit4::class)
class PkceSessionClientTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private lateinit var store: SecureSessionStore
    @Before fun setUp() { store = SecureSessionStore(context).also { it.clearAll() } }
    @After fun tearDown() { store.clearAll() }
    private class FakeTransport(var exchangeStatus: Int = 400, var onExchange: (() -> Unit)? = null, var onLogout: (() -> Unit)? = null) : PkceTransport {
        val urls = mutableListOf<String>()
        val userId = "a".repeat(26)
        override fun postJson(url: String, token: String?, body: ByteArray, maxBytes: Int): HttpResult {
            urls.add(url)
            if (url.endsWith("/code-exchange")) {
                onExchange?.invoke()
                return if (exchangeStatus == 200) HttpResult(200, emptyList(), "{\"token\":\"mock-jwt-token-123\"}".toByteArray()) else HttpResult(exchangeStatus, emptyList(), ByteArray(0))
            }
            if (url.endsWith("/users/logout")) onLogout?.invoke()
            return HttpResult(200, emptyList(), ByteArray(0))
        }
        override fun get(url: String, token: String?, maxBytes: Int): HttpResult { urls.add(url); return HttpResult(200, emptyList(), "{\"id\":\"$userId\",\"username\":\"alice\"}".toByteArray()) }
    }
    private fun callbackFor(srv: String, code: String = "B".repeat(43), extra: String = ""): String =
        "mmauth://callback?login_code=$code&code=$code&srv=${URLEncoder.encode(srv, "UTF-8")}$extra"
    @Test fun pkcePairMatchesRfc7636Vector() {
        assertEquals("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", Pkce.s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"))
        val a = Pkce.new(); val b = Pkce.new()
        assertTrue(listOf(a.verifier, a.challenge, a.state).all { it.length == 43 } && authPkceValid(a.state, a.verifier, a.challenge))
        assertTrue(a.verifier != b.verifier && a.state != b.state)
        assertFalse(a.toString().contains(a.verifier)); assertEquals("PkcePair(<redacted>)", a.toString())
    }
    @Test fun beginBuildsStrictUrlAndValidatesOrigin() {
        val c = PkceSessionClient(context, store = store)
        val url = c.begin("https://chat.example.com", "oidc")
        assertTrue(url.startsWith("https://chat.example.com/api/v1/oauth2/oidc/login?mobile=true&state="))
        assertTrue(url.contains("code_challenge=") && url.contains("redirect_to=mmauth%3A%2F%2Fcallback"))
        assertFalse(url.contains("code_verifier") || url.contains("token=")); assertTrue(c.activeAttemptId() != null)
        val c2 = PkceSessionClient(context, store = store)
        assertThrowsFfi { c2.begin("http://example.com", "oidc") }; assertNull(c2.activeAttemptId())
        assertThrowsFfi { c2.begin("https://chat.example.com", "../evil") }; assertNull(c2.activeAttemptId())
    }
    private fun assertThrowsFfi(block: () -> Unit) { try { block(); throw AssertionError("expected FfiException") } catch (_: FfiException) {} }
    @Test fun callbackRejectsSpoofedRedirectWithoutCancelingPendingFlow() {
        val fake = FakeTransport(); val c = PkceSessionClient(context, store = store, transport = fake)
        c.begin("https://chat.example.com", "oidc")
        val attempt = c.activeAttemptId()
        val srvBad = "https%3A%2F%2Fchat.example.com"
        val bad = listOf(
            "http://callback?login_code=MARKER_SECRET_CODE_123&srv=$srvBad", "mmauth://evil?login_code=MARKER_SECRET_CODE_123&srv=$srvBad",
            callbackFor("https://evil.example.com", "MARKER_SECRET_CODE_123"), callbackFor("https://chat.example.com", extra = "&token=MARKER_SECRET_CODE_123"),
        )
        for (url in bad) {
            val e = try { c.handleRedirect(url); throw AssertionError("expected rejection") } catch (e: PkceClientException) { e }
            assertNull(e.cause); assertFalse(e.toString().contains("MARKER_SECRET_CODE_123")); assertEquals(attempt, c.activeAttemptId())
        }
        assertTrue(fake.urls.isEmpty())
        val e2 = try { c.handleRedirect(callbackFor("https://chat.example.com")); throw AssertionError("expected 400") } catch (e: PkceClientException) { e }
        assertEquals("invalid_request", e2.kind); assertTrue(fake.urls.size >= 1)
    }
    @Test fun exchangeFailureAndStaleAttemptNeverPersistToken() {
        val fake = FakeTransport(400); val c = PkceSessionClient(context, store = store, transport = fake)
        c.begin("https://chat.example.com", "oidc")
        val marker = "M".repeat(43)
        val e = try { c.handleRedirect(callbackFor("https://chat.example.com", marker)); throw AssertionError("expected 400") } catch (e: PkceClientException) { e }
        assertEquals("invalid_request", e.kind); assertNull(e.cause)
        assertFalse(e.toString().contains(marker)); assertNull(store.active())
        fake.exchangeStatus = 200; c.begin("https://chat.example.com", "oidc")
        val res = c.handleRedirect(callbackFor("https://chat.example.com"))
        assertEquals(26, res.userId.length); assertEquals("alice", res.username)
        assertEquals("mock-jwt-token-123", store.active()!!.token); assertEquals(res.storageKey, store.active()!!.storageKey)
        c.logout(); assertNull(store.active()); assertTrue(store.listNamespaces().isEmpty())
        val c3 = PkceSessionClient(context, store = store, transport = fake)
        c3.begin("https://chat.example.com", "oidc")
        fake.onExchange = { c3.begin("https://chat.example.com", "oidc") }
        try { c3.handleRedirect(callbackFor("https://chat.example.com")); throw AssertionError("stale must fail") } catch (_: PkceClientException) {}
        assertNull(store.active()); assertTrue(store.listNamespaces().isEmpty()); assertTrue(c3.activeAttemptId() != null)
    }
    @Test fun storeSaveFailureRollsBackActiveMachine() {
        val fake = FakeTransport(exchangeStatus = 200); val machine = FfiSessionMachine()
        val c = PkceSessionClient(context, machine = machine, store = store, transport = fake, storeSaver = { throw RuntimeException("keystore unavailable") })
        c.begin("https://chat.example.com", "oidc")
        val e = try { c.handleRedirect(callbackFor("https://chat.example.com")); throw AssertionError("expected save failure") } catch (e: PkceClientException) { e }
        assertEquals("exchange_or_verify_failed", e.kind); assertNull(e.cause)
        assertEquals("signed_out", machine.snapshot().phase); assertNull(store.active())
    }
    @Test fun replayAndOfflineLogoutLeaveMachineClean() {
        val fake = FakeTransport(exchangeStatus = 200); val machine = FfiSessionMachine()
        val c = PkceSessionClient(context, machine = machine, store = store, transport = fake)
        c.begin("https://chat.example.com", "oidc"); c.handleRedirect(callbackFor("https://chat.example.com"))
        assertEquals("active", machine.snapshot().phase)
        val calls = fake.urls.size
        val e = try { c.handleRedirect(callbackFor("https://chat.example.com")); throw AssertionError("expected replay fail") } catch (e: PkceClientException) { e }
        assertEquals("no_pending_flow", e.kind); assertEquals(calls, fake.urls.size)
        val offline = object : PkceTransport by fake {
            override fun postJson(url: String, token: String?, body: ByteArray, maxBytes: Int): HttpResult = throw java.io.IOException("offline")
        }
        val out = PkceSessionClient(context, machine = machine, store = store, transport = offline).logout()
        assertTrue(out.localCleared); assertFalse(out.serverRevocationConfirmed)
        assertNull(store.active()); assertEquals("signed_out", machine.snapshot().phase)
        val f3 = FakeTransport(400); val m3 = FfiSessionMachine()
        val c3 = PkceSessionClient(context, machine = m3, store = store, transport = f3)
        c3.begin("https://chat.example.com", "oidc"); c3.cancel(c3.activeAttemptId())
        val e3 = try { c3.handleRedirect(callbackFor("https://chat.example.com")); throw AssertionError() } catch (e: PkceClientException) { e }
        assertEquals("no_pending_flow", e3.kind); assertTrue(f3.urls.isEmpty())
        c3.begin("https://chat.example.com", "oidc")
        try { c3.handleRedirect(callbackFor("https://chat.example.com")) } catch (_: PkceClientException) {}
        assertEquals("signed_out", m3.snapshot().phase)
    }
    @Test fun cancelDuringExchangePreventsTokenPersistence() {
        val fake = FakeTransport(exchangeStatus = 200); val machine = FfiSessionMachine()
        val entered = java.util.concurrent.CountDownLatch(1); val release = java.util.concurrent.CountDownLatch(1)
        val err = java.util.concurrent.atomic.AtomicReference<Exception?>()
        fake.onExchange = { entered.countDown(); release.await(5, java.util.concurrent.TimeUnit.SECONDS) }
        val c = PkceSessionClient(context, machine = machine, store = store, transport = fake)
        c.begin("https://chat.example.com", "oidc"); val attempt = c.activeAttemptId()
        val t = Thread { try { c.handleRedirect(callbackFor("https://chat.example.com")) } catch (e: Exception) { err.set(e) } }
        t.start(); assertTrue(entered.await(5, java.util.concurrent.TimeUnit.SECONDS)); c.cancel(attempt); release.countDown(); t.join(5000)
        assertFalse(t.isAlive); assertTrue(err.get() is PkceClientException); assertNull(store.active()); assertEquals("signed_out", machine.snapshot().phase)
    }
    @Test fun staleLogoutKeepsNewerSavedToken() {
        val fake = FakeTransport(exchangeStatus = 200); val c = PkceSessionClient(context, store = store, transport = fake)
        c.begin("https://chat.example.com", "oidc"); val r = c.handleRedirect(callbackFor("https://chat.example.com"))
        fake.onLogout = { store.save(StoredSession(r.storageKey, "https://chat.example.com", r.userId, "newer-tok-777")) }
        c.logout(); assertEquals("newer-tok-777", store.load(r.storageKey)?.token)
    }
    @Test fun invalidationDuringStoreSaveRemovesTokenAndFailsClosed() {
        val fake = FakeTransport(exchangeStatus = 200); val machine = FfiSessionMachine()
        val c = PkceSessionClient(context, machine = machine, store = store, transport = fake, storeSaver = { s ->
            store.save(s); machine.onUnauthorized()
        })
        c.begin("https://chat.example.com", "oidc")
        val err = try { c.handleRedirect(callbackFor("https://chat.example.com")); null } catch (e: PkceClientException) { e }
        assertEquals("cancelled", err?.kind); assertNull(store.active()); assertEquals("signed_out", machine.snapshot().phase)
    }
    @Test fun optInLiveInvalidCodeExchangeReturns400WithoutStoring() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("LITE_PKCE_LIVE") == "1")
        val base = args.getString("LITE_PKCE_BASE_URL")!!
        val srv = args.getString("LITE_PKCE_SRV")!!
        assertEquals(canonicalServerOrigin(base, false), canonicalServerOrigin(srv, false))
        val c = PkceSessionClient(context, store = store, allowInsecureLocal = false)
        c.begin(base, "oidc")
        val code = "A".repeat(43)
        val e = try { c.handleRedirect(callbackFor(srv, code)); throw AssertionError("expected live 400") } catch (e: PkceClientException) { e }
        assertEquals("invalid_request", e.kind); assertNull(e.cause)
        assertFalse(e.toString().contains(code)); assertNull(store.active())
    }
}
