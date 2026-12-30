package io.rustchat.lite.android

import android.content.Context
import android.content.pm.ApplicationInfo
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.KeyStore
import java.util.UUID
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SecureSessionStoreTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val prefs get() = context.getSharedPreferences("lite_session_keystore_v1", Context.MODE_PRIVATE)
    private fun token(tag: String) = "test-jwt-marker-$tag-9f8e7d6c5b4a-" + UUID.randomUUID().toString()
    private fun session(key: String, tok: String, origin: String = "https://chat.example.com") =
        StoredSession(key, origin, "user-" + key.takeLast(4), tok)
    private fun assertSameSession(e: StoredSession, a: StoredSession?) {
        assertNotNull(a); assertEquals(e.storageKey, a!!.storageKey); assertEquals(e.origin, a.origin)
        assertEquals(e.userId, a.userId); assertEquals(e.token, a.token)
    }
    private fun expectThrows(block: () -> Unit) {
        try { block(); fail("expected exception") } catch (_: SecureStorageException) {}
    }
    private fun expectIae(block: () -> Unit) {
        try { block(); fail("expected IllegalArgumentException") } catch (_: IllegalArgumentException) {}
    }

    @After
    fun tearDown() {
        SecureSessionStore(context).clearAll()
        prefs.edit().clear().commit()
    }

    @Test
    fun roundTripAndColdRestartPersistence() {
        val a = session("lite:v1:origin|userA", token("A"))
        SecureSessionStore(context).save(a)
        val fresh = SecureSessionStore(context)
        assertSameSession(a, fresh.active())
        assertSameSession(a, fresh.load(a.storageKey))
        assertEquals(listOf(a.storageKey), fresh.listNamespaces())
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        assertTrue(ks.containsAlias("lite_secure_session_master_v1"))
        assertEquals(KeyProperties.KEY_ALGORITHM_AES, ks.getKey("lite_secure_session_master_v1", null).algorithm)
    }

    @Test
    fun tokenNeverInPlaintextPrefsXmlOrToString() {
        val a = session("lite:v1:origin|userA", token("A"))
        val b = session("lite:v1:origin2|userB", token("B"), "https://two.example.com")
        val store = SecureSessionStore(context)
        store.save(a); store.save(b)
        val raw = prefs.getString("envelope", null)!!
        val parts = raw.split(':')
        assertEquals(2, parts.size)
        assertEquals(12, Base64.decode(parts[0], Base64.NO_WRAP).size)
        assertTrue(Base64.decode(parts[1], Base64.NO_WRAP).isNotEmpty())
        val xml = File(context.filesDir.parent, "shared_prefs/lite_session_keystore_v1.xml")
        assertTrue(xml.exists())
        val diskText = xml.readText()
        for (secret in listOf(a.token, b.token, "token\":\"")) {
            assertFalse(diskText.contains(secret))
            for (v in prefs.all.values) assertFalse(v.toString().contains(secret))
        }
        assertFalse(a.toString().contains(a.token))
        assertFalse(b.toString().contains(b.token))
        assertTrue(a.toString().contains("token=<redacted>"))
    }

    @Test
    fun accountIsolationAndRemoveSemantics() {
        val a = session("lite:v1:one|userA", token("A"), "https://one.example.com")
        val b = session("lite:v1:two|userB", token("B"), "https://two.example.com")
        val store = SecureSessionStore(context)
        store.save(a); store.save(b)
        assertSameSession(a, store.load(a.storageKey))
        assertSameSession(b, store.load(b.storageKey))
        store.save(a) // A becomes active; removing A must not fall back to B
        store.remove(a.storageKey)
        assertNull(store.load(a.storageKey))
        assertNull(store.active())
        assertSameSession(b, store.load(b.storageKey))
        assertSameSession(b, SecureSessionStore(context).load(b.storageKey))
        store.clearAll()
        assertNull(store.active()); assertNull(store.load(a.storageKey)); assertTrue(store.listNamespaces().isEmpty())
        assertFalse(File(context.filesDir.parent, "shared_prefs/lite_session_keystore_v1.xml").readText().contains(a.token))
    }

    @Test
    fun tamperDetectionFailsClosed() {
        val a = session("lite:v1:origin|userA", token("A"))
        val store = SecureSessionStore(context)
        store.save(a)
        val parts = prefs.getString("envelope", null)!!.split(':').toMutableList()
        val i = parts[1].length - 3
        parts[1] = parts[1].substring(0, i) + (if (parts[1][i] == 'A') 'B' else 'A') + parts[1].substring(i + 1)
        prefs.edit().putString("envelope", parts.joinToString(":")).commit()
        expectThrows { store.active() }
        expectThrows { store.load(a.storageKey) }
        expectThrows { store.save(session("other", token("X"))) } // corrupt map not silently wiped
        store.clearAll() // must recover without decrypting tampered envelope
        assertNull(store.active())
    }

    @Test
    fun inputBoundsAndBackupDisabled() {
        val store = SecureSessionStore(context)
        expectIae { store.save(session("k", "")) }
        expectIae { store.save(session("k", "a".repeat(4097))) }
        expectIae { store.save(session("k", "bad token")) }
        expectIae { store.save(session("k", "bad\r\n")) }
        expectIae { store.save(session("   ", token("A"))) }
        expectIae { store.save(session("k".repeat(513), token("A"))) }
        expectIae { store.save(session("k", token("A"), "")) }
        assertTrue(prefs.all.isEmpty())
        assertEquals(0, context.applicationInfo.flags and ApplicationInfo.FLAG_ALLOW_BACKUP)
    }
}
