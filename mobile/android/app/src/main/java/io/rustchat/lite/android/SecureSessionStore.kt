package io.rustchat.lite.android

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject

internal class SecureStorageException(message: String) : Exception(message)

internal class StoredSession(val storageKey: String, val origin: String, val userId: String, val token: String) {
    override fun toString() = "StoredSession(storageKey=$storageKey, origin=$origin, userId=$userId, token=<redacted>)"
}

/**
 * AES-256-GCM envelope in MODE_PRIVATE SharedPreferences wrapped by an Android Keystore master key.
 * [save] makes the record active. Removing active_key leaves active_key null (no cross-account auto-login).
 * Tampered/corrupt envelopes throw [SecureStorageException] from load/active/save/remove so callers choose
 * when to wipe via [clearAll], which writes a fresh empty envelope without decrypting the old one.
 */
internal class SecureSessionStore(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun save(session: StoredSession) = synchronized(lock) {
        require(validKey(session.storageKey) && validOrigin(session.origin) && validUserId(session.userId) && validToken(session.token)) { "invalid session fields" }
        val root = readRoot()
        val entry = JSONObject().put("origin", session.origin).put("user_id", session.userId)
            .put("token", session.token).put("saved_at", System.currentTimeMillis())
        root.getJSONObject("sessions").put(session.storageKey, entry)
        root.put("active_key", session.storageKey)
        writeRoot(root)
    }

    fun load(storageKey: String): StoredSession? = synchronized(lock) {
        if (!validKey(storageKey)) return null
        readRoot().getJSONObject("sessions").optJSONObject(storageKey)?.let { toSession(storageKey, it) }
    }

    fun active(): StoredSession? = synchronized(lock) {
        val root = readRoot()
        if (root.isNull("active_key")) return null
        val key = root.optString("active_key", "")
        if (!validKey(key)) return null
        root.getJSONObject("sessions").optJSONObject(key)?.let { toSession(key, it) }
    }

    fun listNamespaces(): List<String> = synchronized(lock) {
        val sessions = readRoot().getJSONObject("sessions")
        val out = mutableListOf<String>()
        val keys = sessions.keys()
        while (keys.hasNext()) out.add(keys.next())
        out.sorted()
    }

    fun remove(storageKey: String) = synchronized(lock) {
        val root = readRoot()
        root.getJSONObject("sessions").remove(storageKey)
        if (!root.isNull("active_key") && root.optString("active_key") == storageKey) root.put("active_key", JSONObject.NULL)
        writeRoot(root)
    }

    fun removeIfTokenMatches(storageKey: String, token: String) = synchronized(lock) { if (load(storageKey)?.token == token) remove(storageKey) }
    fun clearAll() = synchronized(lock) { writeRoot(emptyRoot()) }

    private fun toSession(key: String, obj: JSONObject): StoredSession {
        val s = StoredSession(key, obj.optString("origin", ""), obj.optString("user_id", ""), obj.optString("token", ""))
        if (!validKey(s.storageKey) || !validOrigin(s.origin) || !validUserId(s.userId) || !validToken(s.token)) {
            throw SecureStorageException("secure storage record invalid")
        }
        return s
    }

    private fun readRoot(): JSONObject {
        try {
            val raw = prefs.getString(PREFS_KEY, null) ?: return emptyRoot()
            if (raw.length > MAX_ENVELOPE_CHARS) throw IllegalArgumentException()
            val parts = raw.split(':')
            if (parts.size != 2 || parts.any { it.isEmpty() }) throw IllegalArgumentException()
            val iv = Base64.decode(parts[0], Base64.NO_WRAP)
            val ct = Base64.decode(parts[1], Base64.NO_WRAP)
            if (iv.size != 12 || ct.isEmpty()) throw IllegalArgumentException()
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, masterKey(), GCMParameterSpec(128, iv))
            val root = JSONObject(String(cipher.doFinal(ct), Charsets.UTF_8))
            if (root.optInt("version", -1) != 1 || root.optJSONObject("sessions") == null) throw IllegalArgumentException()
            return root
        } catch (e: Exception) {
            throw SecureStorageException("secure storage decrypt failed")
        }
    }

    private fun writeRoot(root: JSONObject) {
        val plain = root.toString().toByteArray(Charsets.UTF_8)
        if (plain.size > MAX_PLAIN_BYTES) throw IllegalArgumentException("secure storage payload too large")
        val encoded = try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, masterKey())
            val iv = cipher.iv
            check(iv.size == 12)
            Base64.encodeToString(iv, Base64.NO_WRAP) + ":" + Base64.encodeToString(cipher.doFinal(plain), Base64.NO_WRAP)
        } catch (e: Exception) {
            throw SecureStorageException("secure storage encrypt failed")
        }
        if (!prefs.edit().putString(PREFS_KEY, encoded).commit()) throw IllegalStateException("secure storage write failed")
    }

    private fun masterKey() = KeyStore.getInstance("AndroidKeyStore").run {
        load(null)
        if (!containsAlias(KEY_ALIAS)) {
            val spec = KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setUserAuthenticationRequired(false) // background token refresh / WS connect must not gate on lockscreen UI
                .build()
            KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run { init(spec); generateKey() }
        }
        getKey(KEY_ALIAS, null) ?: throw SecureStorageException("secure storage key unavailable")
    }

    private fun emptyRoot() = JSONObject().put("version", 1).put("active_key", JSONObject.NULL).put("sessions", JSONObject())
    private fun validKey(v: String) = v.isNotBlank() && v.length <= 512 && v.none { it.isISOControl() }
    private fun validOrigin(v: String) = v.isNotBlank() && v.length <= 2048 && v.none { it.isISOControl() }
    private fun validUserId(v: String) = v.isNotBlank() && v.length <= 64 && v.none { it.isISOControl() }
    private fun validToken(v: String) = v.isNotEmpty() && v.length <= 4096 && v.all { it.code in 0x21..0x7e }

    companion object {
        private val lock = Any()
        private const val PREFS_NAME = "lite_session_keystore_v1"
        private const val PREFS_KEY = "envelope"
        private const val KEY_ALIAS = "lite_secure_session_master_v1"
        private const val MAX_PLAIN_BYTES = 32 * 1024
        private const val MAX_ENVELOPE_CHARS = 64 * 1024
    }
}
