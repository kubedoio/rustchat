package io.rustchat.lite.android
import android.content.Context
import java.io.IOException
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiSessionMachine
import uniffi.rustchat_lite_ffi.authLoginTokenFromHeader
import uniffi.rustchat_lite_ffi.authPasswordLoginBody
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.classifyHttpStatus
import uniffi.rustchat_lite_ffi.parseUser
internal interface AuthTransport {
    fun post(url: String, token: String?, body: ByteArray, maxBytes: Int): HttpResult
    fun get(url: String, token: String?, maxBytes: Int): HttpResult
}
internal class OkHttpAuthTransport(private val client: BoundedHttpClient = BoundedHttpClient()) : AuthTransport {
    override fun post(url: String, token: String?, body: ByteArray, maxBytes: Int) = client.postJson(url, token, body, maxBytes)
    override fun get(url: String, token: String?, maxBytes: Int) = client.get(url, token, maxBytes)
}
internal class AuthSessionException(val kind: String, message: String) : Exception(message)
internal data class AuthLoginResult(val userId: String, val username: String, val storageKey: String)
internal sealed class RestoreOutcome {
    data class Restored(val userId: String, val username: String, val storageKey: String) : RestoreOutcome()
    object None : RestoreOutcome()
    object OfflineCredentialsKept : RestoreOutcome()
}
internal data class LogoutResult(val localCleared: Boolean, val serverRevocationConfirmed: Boolean)
internal class AuthSessionController(
    context: Context, val machine: FfiSessionMachine = FfiSessionMachine(),
    private val store: SecureSessionStore = SecureSessionStore(context),
    private val http: AuthTransport = OkHttpAuthTransport(), private val allowInsecureLocal: Boolean = false,
    private val onSessionInvalidated: () -> Unit = {},
) {
    private val lock = Any()
    @Volatile private var persistedStorageKey: String? = null
    @Volatile private var boundToken: String? = null
    fun loginPassword(serverUrl: String, loginId: String, password: String): AuthLoginResult {
        val origin = try { canonicalServerOrigin(serverUrl, allowInsecureLocal) } catch (_: FfiException) { throw AuthSessionException("invalid_request", "server origin rejected") }
        val attempt = synchronized(lock) { machine.beginLogin(origin, allowInsecureLocal) }
        val res = try {
            http.post("$origin/api/v4/users/login", null, authPasswordLoginBody(loginId, password), MAX_BODY)
        } catch (_: IOException) {
            machine.cancelLogin(attempt); throw AuthSessionException("network", "login transport failed")
        } catch (_: FfiException) {
            machine.cancelLogin(attempt); throw AuthSessionException("invalid_request", "login request invalid")
        }
        val hs = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat"))
        if (!hs.ok) { machine.cancelLogin(attempt); throw AuthSessionException(hs.kind, "login rejected") }
        val token: String
        val user = try {
            token = authLoginTokenFromHeader(res.header("Token") ?: throw IllegalArgumentException())
            parseUser(res.body)
        } catch (_: Exception) {
            machine.cancelLogin(attempt); throw AuthSessionException("malformed_response", "login response malformed")
        }
        return synchronized(lock) {
            val ns = try { machine.completeLogin(attempt, user.id) } catch (_: FfiException) { throw AuthSessionException("cancelled", "login attempt cancelled") }
            try { store.save(StoredSession(ns.storageKey, ns.origin, user.id, token)) } catch (e: Exception) {
                machine.logout(false); persistedStorageKey = null; boundToken = null; throw e
            }
            persistedStorageKey = ns.storageKey; boundToken = token
            AuthLoginResult(user.id, user.username, ns.storageKey)
        }
    }
    fun restore(): RestoreOutcome {
        val (stored, generation) = synchronized(lock) {
            val s = store.active() ?: run { if (persistedStorageKey == null) machine.logout(false); return RestoreOutcome.None } // clear orphan memory
            s to machine.snapshot().generation
        }
        val origin = try { canonicalServerOrigin(stored.origin, allowInsecureLocal) } catch (_: FfiException) {
            if (wipeAuth(stored, generation)) onSessionInvalidated(); return RestoreOutcome.None
        }
        val res = try { http.get("$origin/api/v4/users/me", stored.token, MAX_BODY) } catch (_: IOException) {
            return RestoreOutcome.OfflineCredentialsKept
        }
        val hs = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat"))
        if (hs.kind == "unauthorized") { if (wipeAuth(stored, generation)) onSessionInvalidated(); return RestoreOutcome.None }
        if (!hs.ok) return RestoreOutcome.OfflineCredentialsKept
        val user = try { parseUser(res.body) } catch (_: FfiException) { return RestoreOutcome.OfflineCredentialsKept }
        if (user.id != stored.userId) { if (wipeAuth(stored, generation)) onSessionInvalidated(); return RestoreOutcome.None }
        return synchronized(lock) {
            if (!machine.isGenerationCurrent(generation)) return RestoreOutcome.OfflineCredentialsKept
            val ns = machine.restoreVerified(origin, user.id, allowInsecureLocal)
            persistedStorageKey = stored.storageKey; boundToken = stored.token
            RestoreOutcome.Restored(user.id, user.username, ns.storageKey)
        }
    }
    fun logout(): LogoutResult = logoutPath("/api/v4/users/logout")
    fun revokeAllAndLogout(): LogoutResult = logoutPath("/api/v4/users/sessions/revoke/all")
    private fun logoutPath(path: String): LogoutResult {
        val (stored, generation) = synchronized(lock) {
            val s = try { val key = persistedStorageKey; val tok = boundToken
                if (key != null && tok != null) store.load(key)?.let { StoredSession(key, it.origin, it.userId, tok) } else store.active()
            } catch (_: Exception) { null }
            s to machine.snapshot().generation
        }
        var confirmed = false
        if (stored != null) {
            val origin = try { canonicalServerOrigin(stored.origin, allowInsecureLocal) } catch (_: FfiException) { null }
            if (origin != null) try { val res = http.post("$origin$path", stored.token, ByteArray(0), MAX_BODY)
                confirmed = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat")).ok
            } catch (_: IOException) { confirmed = false }
        }
        return synchronized(lock) {
            val cleared = try { if (stored != null) { removeMatching(stored); store.load(stored.storageKey)?.token != stored.token } else store.active() == null } catch (_: Exception) { false }
            if (machine.isGenerationCurrent(generation)) { persistedStorageKey = null; boundToken = null; machine.logout(confirmed) }
            LogoutResult(localCleared = cleared, serverRevocationConfirmed = confirmed)
        }
    }
    fun onHttpUnauthorized() { if (synchronized(lock) { clearLocalNow() }) onSessionInvalidated() }
    fun onWsClosed(code: Long, generation: Long) {
        val wiped = synchronized(lock) {
            if (!machine.isGenerationCurrent(generation) || machine.onTerminalClose(code) == null) return@synchronized false
            clearLocalNow()
        }
        if (wiped) onSessionInvalidated()
    }
    fun isActive(): Boolean = machine.snapshot().phase == "active"
    fun currentUserId(): String? = machine.snapshot().userId
    fun hasPersistedSession(): Boolean = synchronized(lock) { store.active() != null }
    private fun clearLocalNow(): Boolean {
        val generation = machine.snapshot().generation; val key = persistedStorageKey
        if (key != null) { try { boundToken?.let { store.removeIfTokenMatches(key, it) } } catch (_: Exception) {}
            persistedStorageKey = null; boundToken = null; if (machine.isGenerationCurrent(generation)) machine.onUnauthorized(); return true }
        val snap = machine.snapshot(); val active = try { store.active() } catch (_: Exception) { null }
        if (snap.phase != "active" || active == null || active.userId != snap.userId) return false
        try { store.removeIfTokenMatches(active.storageKey, active.token) } catch (_: Exception) {}
        if (machine.isGenerationCurrent(generation)) machine.onUnauthorized()
        boundToken = null; return true
    }
    private fun removeMatching(stored: StoredSession) = store.removeIfTokenMatches(stored.storageKey, stored.token)
    private fun wipeAuth(stored: StoredSession, generation: Long): Boolean = synchronized(lock) {
        removeMatching(stored)
        if (!machine.isGenerationCurrent(generation)) return@synchronized false
        persistedStorageKey = null; boundToken = null; machine.onUnauthorized(); true
    }
    private companion object { const val MAX_BODY = 64 * 1024 }
}
