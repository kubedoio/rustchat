package io.rustchat.lite.android

import android.content.Intent
import android.net.Uri
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.parseUser

@RunWith(AndroidJUnit4::class)
class PkceBrowserFlowTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val optIn get() = InstrumentationRegistry.getArguments().getString("LITE_RUN_BROWSER_PKCE") == "1"
    private lateinit var store: SecureSessionStore

    @Before fun setUp() {
        assumeTrue(optIn)
        store = SecureSessionStore(context)
        OAuthCallbackBus.clear()
        store.clearAll()
    }

    @After fun tearDown() {
        OAuthCallbackBus.clear()
        if (optIn) store.clearAll()
    }

    @Test fun realChromePkceSystemBrowserLoginExchangesAndPersistsSession() {
        val args = InstrumentationRegistry.getArguments()
        val base = args.getString("LITE_PKCE_BASE_URL") ?: throw AssertionError("LITE_PKCE_BASE_URL required")
        val client = PkceSessionClient(context, store = store, allowInsecureLocal = false)
        val url = client.begin(base, "oidc")
        context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        Log.i("LitePkceE2E", "browser_launched")

        val deepLink = OAuthCallbackBus.take(120) ?: throw AssertionError("no OAuth callback within 120s")
        val result = client.handleRedirect(deepLink)
        assertEquals(26, result.userId.length)
        assertTrue(result.username.isNotEmpty())
        val expectedUser = args.getString("LITE_EXPECTED_OIDC_USER")
        if (!expectedUser.isNullOrEmpty()) assertEquals(expectedUser, result.username)

        val stored = store.active() ?: throw AssertionError("session not persisted")
        assertTrue(stored.token.isNotEmpty())
        assertEquals(result.storageKey, stored.storageKey)
        assertEquals(result.userId, stored.userId)

        val origin = canonicalServerOrigin(base, false)
        val me = BoundedHttpClient().get("$origin/api/v4/users/me", stored.token, 65536)
        assertEquals(200, me.status)
        assertEquals(result.userId, parseUser(me.body).id)
        Log.i("LitePkceE2E", "exchange_persisted_and_users_me_verified")

        val logout = client.logout()
        assertTrue(logout.localCleared)
        assertTrue(logout.serverRevocationConfirmed)
        assertTrue(store.active() == null)
        Log.i("LitePkceE2E", "logout_revoked_and_cleared")
    }
}
