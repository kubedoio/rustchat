package io.rustchat.lite.android

import android.content.Context
import android.content.SharedPreferences
import android.content.pm.ApplicationInfo
import androidx.compose.runtime.mutableStateOf
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailabilityLight
import com.google.android.gms.tasks.Tasks
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.messaging.FirebaseMessaging
import java.util.UUID
import java.util.concurrent.TimeUnit
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiPushDedup
import uniffi.rustchat_lite_ffi.buildLiteDeviceAttachBody
import uniffi.rustchat_lite_ffi.buildLiteDeviceDetachBody
import uniffi.rustchat_lite_ffi.liteDeviceIdForInstall
import uniffi.rustchat_lite_ffi.nativePushProfileSupported
import uniffi.rustchat_lite_ffi.pushDeviceAttachPath

internal const val CLIENT_CONFIG_CAPABILITY_PATH = "/api/v4/config/client?format=old"

internal enum class PushRegistrationState(val label: String) {
    DisabledByUser("Disabled"),
    PermissionRequired("Notification permission required"),
    UnsupportedServer("UnsupportedServer — server does not support native push"),
    PlayServicesUnavailable("Google Play Services unavailable"),
    ProviderNotConfigured("Push provider not configured on this build"),
    Ready("Ready"),
    Registered("Registered"),
    Error("Error"),
}

internal fun interface PushTokenSource {
    fun fetchToken(): String?
}

internal object FirebaseRuntime {
    fun ensureInitialized(context: Context): Boolean = try {
        if (FirebaseApp.getApps(context).isNotEmpty()) {
            true
        } else {
            val appId = BuildConfig.LITE_FCM_APP_ID.trim()
            val senderId = BuildConfig.LITE_FCM_SENDER_ID.trim()
            val projectId = BuildConfig.LITE_FCM_PROJECT_ID.trim()
            if (appId.isBlank() || senderId.isBlank()) {
                false
            } else {
                val builder = FirebaseOptions.Builder().setApplicationId(appId).setGcmSenderId(senderId)
                if (projectId.isNotBlank()) builder.setProjectId(projectId)
                FirebaseApp.initializeApp(context, builder.build()) != null
            }
        }
    } catch (_: Exception) {
        false
    }
}

internal class FcmTokenSource(private val context: Context) : PushTokenSource {
    override fun fetchToken(): String? {
        if (!FirebaseRuntime.ensureInitialized(context)) return null
        return try {
            Tasks.await(FirebaseMessaging.getInstance().token, 10, TimeUnit.SECONDS)?.takeIf { it.isNotBlank() }
        } catch (_: Exception) {
            null
        }
    }
}

internal class PushCoordinator(
    private val prefs: SharedPreferences,
    private val sessionProvider: () -> StoredSession?,
    private val transport: PushHttpTransport,
    private val tokenSource: PushTokenSource,
    private val isPlayServicesAvailable: () -> Boolean,
    private val isNotificationPermissionGranted: () -> Boolean,
    private val isProviderConfigured: () -> Boolean,
    val dedup: FfiPushDedup = FfiPushDedup(),
    private val onClearPendingTarget: () -> Unit = {},
) {
    val status = mutableStateOf(PushRegistrationState.DisabledByUser)
    val errorCode = mutableStateOf<String?>(null)
    val lock = Any()

    val state: PushRegistrationState get() = status.value
    val stateLabel: String get() = status.value.label + (errorCode.value?.let { " ($it)" } ?: "")

    private fun update(next: PushRegistrationState, code: String? = null): PushRegistrationState {
        errorCode.value = code
        status.value = next
        return next
    }

    private fun toggleKey(session: StoredSession) = "enabled:${session.origin}:${session.userId}"
    private fun attachedKey(session: StoredSession) = "attached:${session.origin}:${session.userId}"

    fun installHex(): String = synchronized(prefsLock) {
        val existing = prefs.getString(KEY_INSTALL_HEX, null)
        if (existing != null && existing.length == 32 && existing.all { it in "0123456789abcdef" }) {
            existing
        } else {
            val fresh = UUID.randomUUID().toString().replace("-", "")
            prefs.edit().putString(KEY_INSTALL_HEX, fresh).commit()
            fresh
        }
    }

    fun deviceId(): String = liteDeviceIdForInstall("android", installHex())

    fun isToggleEnabled(session: StoredSession): Boolean = prefs.getBoolean(toggleKey(session), false)
    fun isEnabledForCurrentSession(): Boolean = sessionProvider()?.let { isToggleEnabled(it) } ?: false

    private fun setAttached(session: StoredSession, attached: Boolean, deviceId: String? = null) {
        val editor = prefs.edit().putBoolean(attachedKey(session), attached)
        if (deviceId != null) editor.putString("last_device_id:${session.origin}:${session.userId}", deviceId)
        editor.commit()
    }

    fun setToggleEnabled(enabled: Boolean): PushRegistrationState {
        if (enabled) {
            val session = sessionProvider()
            if (session != null) prefs.edit().putBoolean(toggleKey(session), true).commit()
            return syncRegistration()
        }
        // Serialize against any in-flight attach (which holds lock): PUT completes first, DELETE runs last.
        return synchronized(lock) {
            val session = sessionProvider()
            if (session != null) {
                prefs.edit().putBoolean(toggleKey(session), false).commit()
                detachSessionLocked(session)
            }
            clearLocalState()
            update(PushRegistrationState.DisabledByUser)
        }
    }

    fun syncRegistration(): PushRegistrationState = synchronized(lock) { registerGatedLocked(null) }

    fun onNewToken(token: String) {
        if (token.isBlank()) return
        synchronized(lock) { registerGatedLocked(token) }
    }

    fun providerAndPlayServicesReady(): Boolean = isPlayServicesAvailable() && isProviderConfigured()

    // Callers hold lock. Never prompts OS permission; provider config precedes permission check.
    private fun registerGatedLocked(tokenOverride: String?): PushRegistrationState {
        val session = sessionProvider() ?: run {
            clearLocalState()
            return update(PushRegistrationState.DisabledByUser, "no_session")
        }
        if (!isToggleEnabled(session)) return update(PushRegistrationState.DisabledByUser)
        if (!isPlayServicesAvailable()) return update(PushRegistrationState.PlayServicesUnavailable)
        if (!isProviderConfigured()) return update(PushRegistrationState.ProviderNotConfigured)
        if (!isNotificationPermissionGranted()) return update(PushRegistrationState.PermissionRequired)
        if (!serverSupportsNativePush(session)) return update(PushRegistrationState.UnsupportedServer)
        val token = if (tokenOverride != null) tokenOverride else {
            try { tokenSource.fetchToken() } catch (_: Exception) { null }
                ?: return update(PushRegistrationState.Error, "token_unavailable")
        }
        return attach(session, token)
    }

    private fun attach(session: StoredSession, token: String): PushRegistrationState {
        val deviceId = try { deviceId() } catch (_: FfiException) { return update(PushRegistrationState.Error, "invalid_install_id") }
        val body = try { buildLiteDeviceAttachBody(deviceId, token) } catch (_: FfiException) { return update(PushRegistrationState.Error, "invalid_token") }
        val result = try {
            transport.execute("PUT", session.origin, pushDeviceAttachPath(), session.token, body, 64 * 1024)
        } catch (_: Exception) {
            return update(PushRegistrationState.Error, "network")
        }
        val after = sessionProvider()
        if (after == null || after.origin != session.origin || after.userId != session.userId || after.token != session.token) {
            return update(PushRegistrationState.DisabledByUser)
        }
        if (!isToggleEnabled(session)) {
            detachSessionLocked(session)
            return update(PushRegistrationState.DisabledByUser)
        }
        return if (isPushHttpSuccess(result)) {
            setAttached(session, true, deviceId)
            update(PushRegistrationState.Registered)
        } else {
            update(PushRegistrationState.Error, if (result.status in 200..299) "unsupported" else "http_${result.status}")
        }
    }

    private fun serverSupportsNativePush(session: StoredSession): Boolean {
        val res = try {
            transport.execute("GET", session.origin, CLIENT_CONFIG_CAPABILITY_PATH, session.token, null, 256 * 1024)
        } catch (_: Exception) {
            return false
        }
        return isPushHttpSuccess(res) && runCatching { nativePushProfileSupported(res.body) }.getOrDefault(false)
    }

    fun detachSession(session: StoredSession) = synchronized(lock) { detachSessionLocked(session) }

    private fun detachSessionLocked(session: StoredSession) {
        val deviceId = runCatching { deviceId() }.getOrNull() ?: return
        val body = try { buildLiteDeviceDetachBody(deviceId) } catch (_: Exception) { return }
        try { transport.execute("DELETE", session.origin, pushDeviceAttachPath(), session.token, body, 16 * 1024) } catch (_: Exception) {}
        setAttached(session, false)
    }

    // Safe before or after local token wipe: detach authenticates with explicit oldSession.token.
    // Local dedup/pending state clears first; network detach only when opted in or previously attached.
    fun onSessionEnding(oldSession: StoredSession?) = synchronized(lock) {
        clearLocalState()
        update(PushRegistrationState.DisabledByUser)
        if (oldSession != null && (isToggleEnabled(oldSession) || prefs.getBoolean(attachedKey(oldSession), false))) {
            detachSessionLocked(oldSession)
        }
    }

    private fun clearLocalState() {
        dedup.clear()
        onClearPendingTarget()
    }

    companion object {
        private val prefsLock = Any()
        private const val KEY_INSTALL_HEX = "install_id_hex"
    }
}

internal object LitePushRuntime {
    @Volatile private var coordinator: PushCoordinator? = null
    @Volatile private var sharedTransport: StrictPushHttpTransport? = null
    @Volatile var clearPendingTargetInUi: (() -> Unit)? = null

    fun transport(context: Context): StrictPushHttpTransport {
        sharedTransport?.let { return it }
        return synchronized(this) {
            sharedTransport ?: StrictPushHttpTransport(
                allowInsecureLocal = (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0,
            ).also { sharedTransport = it }
        }
    }

    fun get(context: Context): PushCoordinator {
        coordinator?.let { return it }
        return synchronized(this) {
            coordinator ?: create(context.applicationContext).also { coordinator = it }
        }
    }

    private fun create(context: Context): PushCoordinator {
        return PushCoordinator(
            prefs = context.getSharedPreferences("lite_push_prefs_v1", Context.MODE_PRIVATE),
            sessionProvider = { runCatching { SecureSessionStore(context).active() }.getOrNull() },
            transport = transport(context),
            tokenSource = FcmTokenSource(context),
            isPlayServicesAvailable = {
                GoogleApiAvailabilityLight.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS
            },
            isNotificationPermissionGranted = { canPostNotifications(context) },
            isProviderConfigured = { FirebaseRuntime.ensureInitialized(context) },
            onClearPendingTarget = { clearPendingTargetInUi?.invoke() },
        )
    }
}
