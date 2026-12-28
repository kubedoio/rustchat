package io.rustchat.lite.android
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.parseUser
@RunWith(AndroidJUnit4::class)
class BackendTransportSmokeTest {
    private val token = "fixture-ws-token-never-in-url"
    private fun certificates(): Pair<HandshakeCertificates, HandshakeCertificates> {
        val ca = HeldCertificate.Builder().certificateAuthority(0).build()
        val cert = HeldCertificate.Builder().signedBy(ca).addSubjectAlternativeName("localhost").build()
        val server = HandshakeCertificates.Builder().heldCertificate(cert, ca.certificate).build()
        val client = HandshakeCertificates.Builder().addTrustedCertificate(ca.certificate).build()
        return server to client
    }

    private fun tlsClient(trust: HandshakeCertificates): OkHttpClient = OkHttpClient.Builder()
        .sslSocketFactory(trust.sslSocketFactory(), trust.trustManager).callTimeout(5, TimeUnit.SECONDS).build()

    private fun smokeClient(): OkHttpClient =
        OkHttpClient.Builder().callTimeout(10, TimeUnit.SECONDS).build()

    private fun close(client: OkHttpClient) {
        client.dispatcher.cancelAll()
        client.connectionPool.evictAll()
        client.dispatcher.executorService.shutdown()
    }

    private fun wssUrl(server: MockWebServer): String =
        server.url("/api/v4/websocket").toString().replaceFirst("https://", "wss://")

    @Test
    fun headerBearerWssReceivesRealisticHelloAndKeepsTokenOutOfUrl() {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(
            MockResponse.Builder()
                .webSocketUpgrade(object : WebSocketListener() {
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, reason) }
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        webSocket.send(
                            """{"event":"hello","seq":0,"broadcast":{"user_id":"ne9rk39eucjp8jnsejubef4yyy"},"data":{}}""",
                        )
                    }
                })
                .build(),
        )
        server.start()
        val client = tlsClient(clientTls)
        try {
            val received = CountDownLatch(1)
            val closed = CountDownLatch(1)
            val message = AtomicReference<String>()
            val failure = AtomicReference<Throwable>()
            val socket = client.newWebSocket(
                Request.Builder().url(wssUrl(server)).header("Authorization", "Bearer $token").build(),
                object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        message.set(text)
                        received.countDown()
                    }
                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        failure.set(t)
                        received.countDown()
                    }
                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        closed.countDown()
                    }
                },
            )
            assertTrue("hello frame timeout", received.await(5, TimeUnit.SECONDS))
            assertTrue("websocket failed", failure.get() == null)
            val hello = JSONObject(message.get())
            assertEquals("hello", hello.getString("event"))
            assertEquals(0L, hello.getLong("seq"))
            val recorded = server.takeRequest()
            assertEquals("Bearer $token", recorded.headers["Authorization"])
            assertNull(recorded.url.query)
            assertFalse(recorded.url.toString().contains(token))
            assertTrue("socket close rejected", socket.close(1000, "done"))
            assertTrue("close callback timeout", closed.await(5, TimeUnit.SECONDS))
        } finally {
            close(client)
            server.close()
        }
    }

    private fun runChallenge(challengeToken: String, expectedFrames: Int): List<String> {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(
            MockResponse.Builder()
                .webSocketUpgrade(object : WebSocketListener() {
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, reason) }
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        val frame = JSONObject(text)
                        if (frame.optString("action") != "authentication_challenge") return
                        val seq = frame.optLong("seq")
                        if (frame.optJSONObject("data")?.optString("token") == token) {
                            webSocket.send("""{"status":"OK","seq_reply":$seq}""")
                            webSocket.send("""{"event":"hello","seq":0}""")
                        } else {
                            webSocket.send("""{"status":"FAIL","seq_reply":$seq,"error":"Invalid token"}""")
                        }
                    }
                })
                .build(),
        )
        server.start()
        val client = tlsClient(clientTls)
        val frames = CopyOnWriteArrayList<String>()
        try {
            val done = CountDownLatch(1)
            val closed = CountDownLatch(1)
            val failure = AtomicReference<Throwable>()
            val socket = client.newWebSocket(
                Request.Builder().url(wssUrl(server)).build(),
                object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        val challenge = JSONObject()
                            .put("action", "authentication_challenge")
                            .put("seq", 7)
                            .put("data", JSONObject().put("token", challengeToken))
                        webSocket.send(challenge.toString())
                    }
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        frames.add(text)
                        val status = JSONObject(text).optString("status")
                        if (frames.size == expectedFrames || status == "FAIL") {
                            done.countDown()
                            webSocket.close(1000, "done")
                        }
                    }
                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        failure.set(t)
                        done.countDown()
                        closed.countDown()
                    }
                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        closed.countDown()
                    }
                },
            )
            assertTrue("challenge reply timeout", done.await(5, TimeUnit.SECONDS))
            assertTrue("close callback timeout", closed.await(5, TimeUnit.SECONDS))
            assertTrue("challenge websocket failed", failure.get() == null)
            val recorded = server.takeRequest()
            assertNull(recorded.headers["Authorization"])
            assertFalse(recorded.url.toString().contains(token))
            assertFalse(recorded.url.toString().contains(challengeToken))
            return frames.toList()
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun authenticationChallengeValidTokenReturnsOkThenHello() {
        val frames = runChallenge(token, 2)
        assertEquals(2, frames.size)
        val ok = JSONObject(frames[0])
        assertEquals("OK", ok.getString("status"))
        assertEquals(7L, ok.getLong("seq_reply"))
        assertEquals("hello", JSONObject(frames[1]).optString("event"))
    }

    @Test
    fun authenticationChallengeWrongTokenReturnsFailWithoutLeakingToken() {
        val wrongToken = "wrong-fixture-token-999"
        val frames = runChallenge(wrongToken, 1)
        assertEquals(1, frames.size)
        val fail = JSONObject(frames[0])
        assertEquals("FAIL", fail.getString("status"))
        assertEquals(7L, fail.getLong("seq_reply"))
        assertEquals("Invalid token", fail.getString("error"))
        assertFalse(frames[0].contains(wrongToken))
        assertFalse(frames[0].contains(token))
    }

    // WS auth needs a JWT session access token in LITE_SMOKE_TOKEN; PATs pass /users/me but fail WS.
    private fun smokeArgs(): Pair<String, String> {
        val args = InstrumentationRegistry.getArguments()
        val base = args.getString("LITE_SMOKE_BASE_URL").orEmpty().trimEnd('/')
        val smokeToken = args.getString("LITE_SMOKE_TOKEN").orEmpty()
        assumeTrue("LITE_SMOKE_BASE_URL and LITE_SMOKE_TOKEN required", base.isNotBlank() && smokeToken.isNotBlank())
        return base to smokeToken
    }

    @Test
    fun smokeClientConfigOldFormatReturns200() {
        val (base, smokeToken) = smokeArgs()
        val client = smokeClient()
        try {
            val request = Request.Builder()
                .url("$base/api/v4/config/client?format=old")
                .header("Authorization", "Bearer $smokeToken")
                .build()
            assertFalse(request.url.toString().contains(smokeToken))
            client.newCall(request).execute().use { response ->
                assertEquals(200, response.code)
                assertTrue(JSONObject(response.body.string()).length() > 0)
            }
        } finally {
            close(client)
        }
    }

    @Test
    fun smokeUsersMeParsesThroughRustFfi() {
        val (base, smokeToken) = smokeArgs()
        val client = smokeClient()
        try {
            val request = Request.Builder()
                .url("$base/api/v4/users/me")
                .header("Authorization", "Bearer $smokeToken")
                .build()
            assertFalse(request.url.toString().contains(smokeToken))
            client.newCall(request).execute().use { response ->
                assertEquals(200, response.code)
                val bytes = response.body.bytes()
                assertTrue("unexpected /users/me body size", bytes.isNotEmpty() && bytes.size <= 65536)
                val user = parseUser(bytes)
                assertTrue(user.id.length == 26 && user.id == user.id.lowercase())
                assertTrue(user.username.isNotBlank())
            }
        } finally {
            close(client)
        }
    }

    @Test
    fun smokeWebSocketHeaderAuthReceivesHello() {
        val (base, smokeToken) = smokeArgs()
        val wsBase = if (base.startsWith("https://")) {
            "wss://" + base.removePrefix("https://")
        } else {
            "ws://" + base.removePrefix("http://")
        }
        val client = smokeClient()
        val received = CountDownLatch(1)
        val closed = CountDownLatch(1)
        val event = AtomicReference<String>()
        val failure = AtomicReference<Throwable>()
        try {
            val socket = client.newWebSocket(
                Request.Builder().url("$wsBase/api/v4/websocket").header("Authorization", "Bearer $smokeToken").build(),
                object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        val name = JSONObject(text).optString("event")
                        if (name == "hello") {
                            event.set(name)
                            received.countDown()
                        }
                    }
                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        failure.set(t)
                        received.countDown()
                        closed.countDown()
                    }
                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        closed.countDown()
                    }
                },
            )
            assertTrue("smoke hello timeout", received.await(10, TimeUnit.SECONDS))
            assertEquals("hello", event.get())
            assertTrue("smoke close rejected", socket.close(1000, "done"))
            assertTrue("smoke close timeout", closed.await(5, TimeUnit.SECONDS))
            assertTrue("smoke websocket failed", failure.get() == null)
        } finally {
            close(client)
        }
    }
}
