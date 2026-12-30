package io.rustchat.lite.android
import android.content.Context
import android.util.Base64
import java.security.MessageDigest
import java.security.SecureRandom
import uniffi.rustchat_lite_ffi.FfiSessionMachine
import uniffi.rustchat_lite_ffi.authMobileOauthLoginPath
import uniffi.rustchat_lite_ffi.authParseMobileOauthCallback
import uniffi.rustchat_lite_ffi.authSsoExchangeBody
import uniffi.rustchat_lite_ffi.authSsoTokenFromResponse
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.classifyHttpStatus
import uniffi.rustchat_lite_ffi.parseUser
internal object Pkce {
    private val random = SecureRandom()
    private const val FLAGS = Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING
    class Pair internal constructor(val verifier: String, val challenge: String, val state: String) {
        override fun toString() = "PkcePair(<redacted>)"
    }
    fun randomBase64Url32(): String = Base64.encodeToString(ByteArray(32).also(random::nextBytes), FLAGS)
    fun s256(verifier: String): String =
        Base64.encodeToString(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray(Charsets.US_ASCII)), FLAGS)
    fun new(): Pair = randomBase64Url32().let { Pair(it, s256(it), randomBase64Url32()) }
}
/** Static kind/message only: `cause` is never set so URLs or codes cannot leak via stack traces. */
internal class PkceClientException(val kind: String) : Exception("pkce flow failed: $kind")
internal data class PkceLoginResult(val userId: String, val username: String, val storageKey: String)
internal data class PkceLogoutResult(val localCleared: Boolean, val serverRevocationConfirmed: Boolean)
internal interface PkceTransport {
    fun get(url: String, token: String?, maxBytes: Int): HttpResult
    fun postJson(url: String, token: String?, body: ByteArray, maxBytes: Int): HttpResult
}
private class BoundedPkceTransport(private val http: BoundedHttpClient = BoundedHttpClient()) : PkceTransport {
    override fun get(url: String, token: String?, maxBytes: Int) = http.get(url, token, maxBytes)
    override fun postJson(url: String, token: String?, body: ByteArray, maxBytes: Int) = http.postJson(url, token, body, maxBytes)
}
internal class PkceSessionClient(
    context: Context,
    private val machine: FfiSessionMachine = FfiSessionMachine(),
    private val store: SecureSessionStore = SecureSessionStore(context),
    private val allowInsecureLocal: Boolean = false,
    private val transport: PkceTransport = BoundedPkceTransport(),
    private val storeSaver: (StoredSession) -> Unit = { s -> store.save(s) },
) {
    private class Pending(val attemptId: Long, val origin: String, val pair: Pkce.Pair)
    private val lock = Any()
    private var pending: Pending? = null
    @Volatile private var persistedStorageKey: String? = null
    fun begin(serverUrl: String, providerKey: String): String {
        val origin = canonicalServerOrigin(serverUrl, allowInsecureLocal)
        val pair = Pkce.new()
        val path = authMobileOauthLoginPath(providerKey, pair.state, pair.challenge)
        require(path.startsWith("/"))
        val attempt = synchronized(lock) {
            machine.beginLogin(origin, allowInsecureLocal).also { pending = Pending(it, origin, pair) }
        }
        return origin + path
    }
    fun cancel(attemptId: Long?) = synchronized(lock) {
        val p = pending
        if (p != null && (attemptId == null || p.attemptId == attemptId)) pending = null
        val id = attemptId ?: p?.attemptId
        if (id != null) machine.cancelLogin(id)
    }
    fun activeAttemptId(): Long? = synchronized(lock) { pending?.attemptId }
    fun handleRedirect(redirectUrl: String): PkceLoginResult {
        val p = synchronized(lock) { pending } ?: throw PkceClientException("no_pending_flow")
        var code: String? = try {
            authParseMobileOauthCallback(redirectUrl, p.origin, allowInsecureLocal)
        } catch (_: Exception) {
            throw PkceClientException("invalid_callback")
        }
        var completed = false
        try {
            synchronized(lock) {
                if (pending !== p) throw PkceClientException("no_pending_flow")
                pending = null
            }
            if (machine.snapshot().pendingAttempt != p.attemptId) throw PkceClientException("stale_attempt")
            val body = authSsoExchangeBody(code!!, p.pair.verifier, p.pair.state)
            val res = transport.postJson(p.origin + "/api/v4/users/login/sso/code-exchange", null, body, 64 * 1024)
            val hs = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat"))
            if (!hs.ok) throw PkceClientException(hs.kind)
            val token = authSsoTokenFromResponse(res.body)
            val me = transport.get(p.origin + "/api/v4/users/me", token, 64 * 1024)
            val meHs = classifyHttpStatus(me.status.toLong(), me.header("Retry-After"), me.header("x-mm-compat"))
            if (!meHs.ok) throw PkceClientException(meHs.kind)
            val user = parseUser(me.body)
            return synchronized(lock) {
                val ns = machine.completeLogin(p.attemptId, user.id)
                completed = true
                val genAfter = machine.snapshot().generation
                storeSaver(StoredSession(ns.storageKey, ns.origin, user.id, token))
                persistedStorageKey = ns.storageKey
                if (!machine.isGenerationCurrent(genAfter)) {
                    runCatching { store.removeIfTokenMatches(ns.storageKey, token) }; persistedStorageKey = null
                    throw PkceClientException("cancelled")
                }
                PkceLoginResult(user.id, user.username, ns.storageKey)
            }
        } catch (e: Exception) {
            if (e is java.util.concurrent.CancellationException) throw e
            synchronized(lock) { if (pending?.attemptId == p.attemptId) pending = null }
            if (completed) machine.logout(false) else machine.cancelLogin(p.attemptId)
            throw if (e is PkceClientException) e else PkceClientException("exchange_or_verify_failed")
        } finally {
            code = ""
        }
    }
    fun logout(): PkceLogoutResult {
        val (generation, saved) = synchronized(lock) { machine.snapshot().generation to (try { persistedStorageKey?.let(store::load) } catch (_: Exception) { null }) }
        val target = saved ?: (try { store.active() } catch (_: Exception) { null })
        var confirmed = false
        if (target != null) confirmed = try {
            val res = transport.postJson(target.origin + "/api/v4/users/logout", target.token, "{}".toByteArray(Charsets.UTF_8), 65536)
            classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat")).ok
        } catch (_: Exception) { false }
        val cleared = synchronized(lock) {
            if (machine.isGenerationCurrent(generation)) { persistedStorageKey = null; pending = null; machine.logout(confirmed) }
            try {
                if (target != null) { store.removeIfTokenMatches(target.storageKey, target.token); store.load(target.storageKey)?.token != target.token } else store.active() == null
            } catch (_: Exception) { false }
        }
        return PkceLogoutResult(cleared, confirmed)
    }
}
