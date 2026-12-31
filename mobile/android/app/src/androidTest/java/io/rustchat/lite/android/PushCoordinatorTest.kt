package io.rustchat.lite.android

import android.app.NotificationManager
import android.content.Context
import androidx.core.app.NotificationManagerCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import mockwebserver3.RecordedRequest
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.FfiPushDedup
import uniffi.rustchat_lite_ffi.pushDeviceAttachPath

@RunWith(AndroidJUnit4::class)
class PushCoordinatorTest {
    private val context: Context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val servers = mutableListOf<MockWebServer>()
    private val prefNames = mutableListOf<String>()
    private val dedups = mutableListOf<FfiPushDedup>()
    private val fcmToken = "fcm-device-token-ABCDEFGH1234567890"

    @After fun tearDown() {
        for (s in servers) runCatching { s.close() }
        servers.clear()
        for (name in prefNames) context.getSharedPreferences(name, Context.MODE_PRIVATE).edit().clear().commit()
        prefNames.clear()
        for (d in dedups) runCatching { d.close() }
        dedups.clear()
    }

    private fun newServer(): MockWebServer = MockWebServer().also { it.start(); servers.add(it) }
    private fun origin(s: MockWebServer) = s.url("/").toString().trimEnd('/')
    private fun pathOf(req: RecordedRequest) = req.url.encodedPath + (req.url.encodedQuery?.let { "?$it" } ?: "")
    private fun prefs(): android.content.SharedPreferences {
        val name = "test_push_" + UUID.randomUUID().toString().replace("-", "")
        prefNames.add(name)
        return context.getSharedPreferences(name, Context.MODE_PRIVATE)
    }
    private fun optIn(prefs: android.content.SharedPreferences, session: StoredSession) {
        prefs.edit().putBoolean("enabled:${session.origin}:${session.userId}", true).commit()
    }
    private fun newDedup() = FfiPushDedup().also { dedups.add(it) }

    private fun okJson() = MockResponse.Builder().code(200).body("""{"status":"OK"}""").build()
    private fun capJsonResponse(native: String? = "true", includeVersion: Boolean = true): MockResponse =
        MockResponse.Builder().code(200).body(capabilityBody(native, includeVersion)).build()

    private fun capabilityBody(native: String? = "true", includeVersion: Boolean = true): String {
        val o = JSONObject()
        if (includeVersion) o.put("Version", "10.2.0")
        if (native != null) o.put("NativePushProfile", native)
        return o.toString()
    }

    private fun coordinator(
        prefs: android.content.SharedPreferences,
        transport: PushHttpTransport = StrictPushHttpTransport(allowInsecureLocal = true),
        sessionRef: () -> StoredSession?,
        tokenSource: PushTokenSource = PushTokenSource { fcmToken },
        playServices: () -> Boolean = { true },
        permissionGranted: () -> Boolean = { true },
        providerConfigured: () -> Boolean = { true },
        dedup: FfiPushDedup = newDedup(),
        onClearPending: () -> Unit = {},
    ) = PushCoordinator(
        prefs = prefs, sessionProvider = sessionRef, transport = transport,
        tokenSource = tokenSource, isPlayServicesAvailable = playServices,
        isNotificationPermissionGranted = permissionGranted, isProviderConfigured = providerConfigured,
        dedup = dedup, onClearPendingTarget = onClearPending,
    )

    @Test
    fun defaultIsExplicitOptInPerAccountWithoutNetwork() {
        val s = newServer()
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        val c = coordinator(p, sessionRef = { sess })
        assertFalse(c.isToggleEnabled(sess))
        assertEquals(PushRegistrationState.DisabledByUser, c.syncRegistration())
        assertEquals(0, s.requestCount)
        assertFalse(c.isEnabledForCurrentSession())
    }

    @Test
    fun unsupportedOrMissingCapabilityNeverAttaches() {
        val bodies = listOf(
            capabilityBody("false"), capabilityBody(null), capabilityBody("true", includeVersion = false), "not-json",
        )
        for (body in bodies) {
            val s = newServer()
            s.enqueue(MockResponse.Builder().code(200).body(body).build())
            val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
            val p = prefs()
            optIn(p, sess)
            val c = coordinator(p, sessionRef = { sess })
            assertEquals(PushRegistrationState.UnsupportedServer, c.syncRegistration())
            assertTrue(c.stateLabel.contains("UnsupportedServer"))
            assertEquals(1, s.requestCount)
            val req = s.takeRequest(2, TimeUnit.SECONDS)!!
            assertEquals("GET", req.method)
            assertEquals(CLIENT_CONFIG_CAPABILITY_PATH, pathOf(req))
            assertEquals("Bearer bearer-A", req.headers["Authorization"])
        }
    }

    @Test
    fun capabilityTrueAttachesExactLiteContractBody() {
        val s = newServer()
        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(p, sessionRef = { sess })
        assertEquals(PushRegistrationState.Registered, c.syncRegistration())
        val capReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        val attachReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals(CLIENT_CONFIG_CAPABILITY_PATH, pathOf(capReq))
        assertEquals("PUT", attachReq.method)
        assertEquals("/api/v4/users/sessions/device", attachReq.url.encodedPath)
        assertEquals("/api/v4/users/sessions/device", pushDeviceAttachPath())
        assertEquals("Bearer bearer-A", attachReq.headers["Authorization"])
        val body = JSONObject(attachReq.body?.utf8().orEmpty())
        val did = body.getString("device_id")
        assertEquals(c.deviceId(), did)
        assertTrue(did.matches(Regex("android_lite_[0-9a-f]{32}:")))
        assertEquals(fcmToken, body.getString("token"))
        assertFalse(did.contains(fcmToken))
        assertEquals("lite", body.getString("client_kind"))
        assertFalse(body.has("platform"))
        assertEquals(3, body.length())
        assertEquals(2, s.requestCount)
    }

    @Test
    fun attachFailuresAndNetworkErrorsReportStaticErrorCodes() {
        val s = newServer()
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(p, sessionRef = { sess })
        for (code in listOf(400, 401, 500, 503)) {
            s.enqueue(capJsonResponse())
            s.enqueue(MockResponse.Builder().code(code).body("boom").build())
            assertEquals(PushRegistrationState.Error, c.syncRegistration())
            assertEquals("http_$code", c.errorCode.value)
        }
        val baseTransport = StrictPushHttpTransport(allowInsecureLocal = true)
        val flakyTransport = object : PushHttpTransport {
            override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
                if (method == "PUT") throw java.io.IOException("simulated attach network failure")
                return baseTransport.execute(method, origin, path, bearerToken, body, maxBytes)
            }
        }
        s.enqueue(capJsonResponse())
        val cNet = coordinator(p, transport = flakyTransport, sessionRef = { sess })
        assertEquals(PushRegistrationState.Error, cNet.syncRegistration())
        assertEquals("network", cNet.errorCode.value)
    }

    @Test
    fun tokenRotationReattachesUpdatedTokenWithSameDeviceId() {
        val s = newServer()
        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(p, sessionRef = { sess })
        assertEquals(PushRegistrationState.Registered, c.syncRegistration())
        c.onNewToken("rotated-token-ZYX987654321")
        val bodies = mutableListOf<JSONObject>()
        repeat(4) {
            val r = s.takeRequest(2, TimeUnit.SECONDS)!!
            if (r.method == "PUT") bodies.add(JSONObject(r.body?.utf8().orEmpty()))
        }
        assertEquals(2, bodies.size)
        assertEquals(bodies[0].getString("device_id"), bodies[1].getString("device_id"))
        assertEquals("rotated-token-ZYX987654321", bodies[1].getString("token"))
    }

    @Test
    fun disableAndLogoutSendDetachDeleteBodyAndIsolateAccounts() {
        val s = newServer()
        val sessA = StoredSession("kA", origin(s), "userA", "bearer-A")
        var active: StoredSession? = sessA
        var pendingCleared = 0
        val d = newDedup()
        val p = prefs()
        optIn(p, sessA)
        val c = coordinator(p, sessionRef = { active }, dedup = d, onClearPending = { pendingCleared++ })

        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        assertEquals(PushRegistrationState.Registered, c.syncRegistration())
        assertEquals("GET", s.takeRequest(2, TimeUnit.SECONDS)!!.method)
        assertEquals("PUT", s.takeRequest(2, TimeUnit.SECONDS)!!.method)
        val deviceId = c.deviceId()
        assertTrue(d.markIfNew("validRef_1234567890abcd"))
        s.enqueue(okJson())
        c.setToggleEnabled(false)
        assertEquals(PushRegistrationState.DisabledByUser, c.state)
        assertEquals(1, pendingCleared)
        assertTrue(d.markIfNew("validRef_1234567890abcd"))
        val del = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("DELETE", del.method)
        assertEquals("/api/v4/users/sessions/device", del.url.encodedPath)
        assertEquals("Bearer bearer-A", del.headers["Authorization"])
        val delBody = JSONObject(del.body?.utf8().orEmpty())
        assertEquals(deviceId, delBody.getString("device_id"))
        assertEquals(1, delBody.length())
        assertNull(s.takeRequest(200, TimeUnit.MILLISECONDS))

        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        c.setToggleEnabled(true)
        assertEquals(PushRegistrationState.Registered, c.state)
        assertEquals("GET", s.takeRequest(2, TimeUnit.SECONDS)!!.method)
        assertEquals("PUT", s.takeRequest(2, TimeUnit.SECONDS)!!.method)
        active = null
        val countBefore = s.requestCount
        c.onNewToken("should-not-attach-token")
        assertEquals(countBefore, s.requestCount)

        // Session end for A detaches A's row using A's bearer before token wipe.
        s.enqueue(okJson())
        c.onSessionEnding(sessA)
        val logoutDel = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("DELETE", logoutDel.method)
        assertEquals("Bearer bearer-A", logoutDel.headers["Authorization"])
        assertEquals(deviceId, JSONObject(logoutDel.body?.utf8().orEmpty()).getString("device_id"))
        assertEquals(PushRegistrationState.DisabledByUser, c.state)

        // Account B sync uses B's session bearer and B's toggle key, never A's token.
        val sessB = StoredSession("kB", origin(s), "userB", "bearer-B")
        active = sessB
        assertFalse(c.isEnabledForCurrentSession()) // opt-in is per (origin, userId), not inherited from user A
        s.enqueue(capJsonResponse())
        s.enqueue(okJson())
        optIn(p, sessB)
        assertEquals(PushRegistrationState.Registered, c.syncRegistration())
        assertEquals("GET", s.takeRequest(2, TimeUnit.SECONDS)!!.method)
        val bPut = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", bPut.method)
        assertEquals("Bearer bearer-B", bPut.headers["Authorization"])
        assertEquals(fcmToken, JSONObject(bPut.body?.utf8().orEmpty()).getString("token"))
    }

    @Test
    fun permissionAndPlayServicesAndProviderGatesBlockAttach() {
        val s = newServer()
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        var tokenCalls = 0
        val ts = PushTokenSource { tokenCalls++; fcmToken }
        val p = prefs()
        optIn(p, sess)

        val cPerm = coordinator(p, sessionRef = { sess }, tokenSource = ts, permissionGranted = { false })
        assertEquals(PushRegistrationState.PermissionRequired, cPerm.syncRegistration())
        assertEquals(0, s.requestCount)

        val cPs = coordinator(p, sessionRef = { sess }, tokenSource = ts, playServices = { false })
        assertEquals(PushRegistrationState.PlayServicesUnavailable, cPs.syncRegistration())
        assertEquals(0, tokenCalls)
        assertEquals(0, s.requestCount)

        val cProv = coordinator(p, sessionRef = { sess }, tokenSource = ts, providerConfigured = { false })
        assertEquals(PushRegistrationState.ProviderNotConfigured, cProv.syncRegistration())
        assertEquals(0, tokenCalls)
        assertEquals(0, s.requestCount)
    }

    @Test
    fun transportRefusesRedirectsSoBearerNeverLeaksToOtherOrigin() {
        val target = newServer()
        val redirector = newServer()
        redirector.enqueue(
            MockResponse.Builder().code(302).setHeader("Location", "${origin(target)}/steal").body("redirect").build(),
        )
        val t = StrictPushHttpTransport(allowInsecureLocal = true)
        val res = t.execute(
            "PUT", origin(redirector), pushDeviceAttachPath(), "secret-bearer",
            """{"device_id":"android_lite_${"a".repeat(32)}:","token":"$fcmToken","client_kind":"lite"}""", 4096,
        )
        assertEquals(302, res.status)
        assertEquals(1, redirector.requestCount)
        assertNull(target.takeRequest(300, TimeUnit.MILLISECONDS))
        assertEquals(0, target.requestCount)
    }

    @Test
    fun notificationModelAndBuilderIgnoreHostilePayloadFields() {
        val hostile = mapOf(
            "body" to "CANARY_SECRET_MESSAGE", "title" to "CANARY_TITLE", "sender_name" to "CANARY_SENDER",
            "channel_id" to "raw-channel", "target_ref" to "validRef_1234567890abcd",
        )
        val model = buildGenericNotificationModel(hostile)
        assertEquals("RustChat", model.title)
        assertEquals("New RustChat activity", model.body)
        assertEquals("validRef_1234567890abcd", model.targetRef)
        val n = buildGenericNotification(context, model)
        assertEquals("RustChat", n.extras.getString("android.title"))
        assertEquals("New RustChat activity", n.extras.getString("android.text"))
        val ch = context.getSystemService(NotificationManager::class.java).getNotificationChannel(PUSH_CHANNEL_ID)
        assertNotNull(ch)
        assertEquals(NotificationManager.IMPORTANCE_DEFAULT, ch!!.importance)
        assertNotNull(NotificationManagerCompat.from(context))

        val genericOnly = buildGenericNotificationModel(mapOf("body" to "evil", "title" to "evil"))
        assertNull(genericOnly.targetRef)
        assertEquals("New RustChat activity", genericOnly.body)
    }

    @Test
    fun m3OptOutDuringSlowAttachSerializesDeleteLastAndNeverEndsRegistered() {
        val methods = CopyOnWriteArrayList<String>()
        val attachedRows = CopyOnWriteArrayList<String>()
        val putStarted = CountDownLatch(1)
        val releasePut = CountDownLatch(1)
        val fake = object : PushHttpTransport {
            override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
                methods.add(method)
                return when {
                    method == "GET" -> HttpResult(200, emptyList(), capabilityBody().toByteArray())
                    method == "PUT" -> {
                        putStarted.countDown()
                        releasePut.await(5, TimeUnit.SECONDS)
                        attachedRows.clear()
                        attachedRows.add("row")
                        HttpResult(200, emptyList(), """{"status":"OK"}""".toByteArray())
                    }
                    method == "DELETE" -> {
                        attachedRows.clear()
                        HttpResult(200, emptyList(), """{"status":"OK"}""".toByteArray())
                    }
                    else -> HttpResult(500, emptyList(), ByteArray(0))
                }
            }
        }
        val sess = StoredSession("k1", "https://chat.example.test", "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(p, transport = fake, sessionRef = { sess })
        val t1 = Thread { c.syncRegistration() }
        t1.start()
        assertTrue(putStarted.await(3, TimeUnit.SECONDS))
        val t2 = Thread { c.setToggleEnabled(false) }
        t2.start()
        Thread.sleep(150)
        releasePut.countDown()
        t1.join(5_000); t2.join(5_000)
        assertFalse(t1.isAlive || t2.isAlive)
        assertEquals("DELETE", methods.last())
        assertTrue(methods.indexOf("PUT") < methods.lastIndexOf("DELETE"))
        assertTrue(attachedRows.isEmpty())
        assertEquals(PushRegistrationState.DisabledByUser, c.state)
        assertFalse(p.getBoolean("attached:${sess.origin}:${sess.userId}", true))
    }

    @Test
    fun l5SessionEndingSkipsNetworkDeleteWhenNeverAttachedButStillClearsLocalState() {
        var httpCalls = 0
        val fake = object : PushHttpTransport {
            override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
                httpCalls++
                return HttpResult(200, emptyList(), "{}".toByteArray())
            }
        }
        val sess = StoredSession("k1", "https://chat.example.test", "userA", "bearer-A")
        var pendingClears = 0
        val d = newDedup()
        val c = coordinator(prefs(), transport = fake, sessionRef = { sess }, dedup = d, onClearPending = { pendingClears++ })
        assertTrue(d.markIfNew("pendingRef123456789"))
        c.onSessionEnding(sess) // toggle default false, never attached
        assertEquals(0, httpCalls)
        assertEquals(1, pendingClears)
        assertTrue(d.markIfNew("pendingRef123456789"))
        assertEquals(PushRegistrationState.DisabledByUser, c.state)
    }

    @Test
    fun l2OnNewTokenRespectsRevokedPermissionAndProviderGateWithoutAttach() {
        val s = newServer()
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        var perm = false
        var provider = true
        val c = coordinator(
            p, sessionRef = { sess },
            permissionGranted = { perm }, providerConfigured = { provider },
        )
        c.onNewToken("rotated-token-abcdef123456")
        assertEquals(PushRegistrationState.PermissionRequired, c.state)
        assertEquals(0, s.requestCount)

        perm = true; provider = false
        c.onNewToken("rotated-token-abcdef123456")
        assertEquals(PushRegistrationState.ProviderNotConfigured, c.state)
        assertEquals(0, s.requestCount)
    }

    @Test
    fun nitProviderAndPlayServicesCheckedBeforePermissionSoNoPermissionPromptStateOnUnconfiguredBuild() {
        val s = newServer()
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(
            p, sessionRef = { sess }, playServices = { true },
            permissionGranted = { false }, providerConfigured = { false },
        )
        assertEquals(PushRegistrationState.ProviderNotConfigured, c.syncRegistration())
        val cPs = coordinator(
            p, sessionRef = { sess }, playServices = { false },
            permissionGranted = { false }, providerConfigured = { false },
        )
        assertEquals(PushRegistrationState.PlayServicesUnavailable, cPs.syncRegistration())
        assertEquals(0, s.requestCount)
    }

    @Test
    fun nitAttachAndCapabilityWith200XmmCompatUnsupportedDoNotMarkRegistered() {
        val s = newServer()
        s.enqueue(capJsonResponse())
        s.enqueue(MockResponse.Builder().code(200).setHeader("x-mm-compat", "unsupported").body("""{"status":"OK"}""").build())
        val sess = StoredSession("k1", origin(s), "userA", "bearer-A")
        val p = prefs()
        optIn(p, sess)
        val c = coordinator(p, sessionRef = { sess })
        assertEquals(PushRegistrationState.Error, c.syncRegistration())
        assertEquals("unsupported", c.errorCode.value)
        assertFalse(p.getBoolean("attached:${sess.origin}:${sess.userId}", false))

        val s2 = newServer()
        s2.enqueue(MockResponse.Builder().code(200).setHeader("x-mm-compat", "unsupported").body(capabilityBody()).build())
        val sess2 = StoredSession("k1", origin(s2), "userA", "bearer-A")
        val p2 = prefs().also { optIn(it, sess2) }
        val c2 = coordinator(p2, sessionRef = { sess2 })
        assertEquals(PushRegistrationState.UnsupportedServer, c2.syncRegistration())
        assertEquals(1, s2.requestCount)
    }
}
