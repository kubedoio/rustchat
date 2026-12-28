package io.rustchat.lite.android

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLPeerUnverifiedException
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer

/** Experimental Android platform transport probe for G1; not wired into the app. */
class PlatformTransportProbeTest {
    private val token = "fixture-token-never-put-in-url"

    private fun certificates(
        serverHost: String = "localhost",
    ): Pair<HandshakeCertificates, HandshakeCertificates> {
        val ca = HeldCertificate.Builder().certificateAuthority(0).build()
        val serverCertificate = HeldCertificate.Builder()
            .signedBy(ca)
            .addSubjectAlternativeName(serverHost)
            .build()
        val server = HandshakeCertificates.Builder()
            .heldCertificate(serverCertificate, ca.certificate)
            .build()
        val client = HandshakeCertificates.Builder()
            .addTrustedCertificate(ca.certificate)
            .build()
        return server to client
    }

    private fun client(trust: HandshakeCertificates): OkHttpClient =
        OkHttpClient.Builder()
            .sslSocketFactory(trust.sslSocketFactory(), trust.trustManager)
            .callTimeout(5, TimeUnit.SECONDS)
            .build()

    private fun close(client: OkHttpClient) {
        client.dispatcher.cancelAll()
        client.connectionPool.evictAll()
        client.dispatcher.executorService.shutdown()
    }

    private fun request(server: MockWebServer) =
        Request.Builder()
            .url(server.url("/api/v4/users/me"))
            .header("Authorization", "Bearer $token")
            .build()

    @Test
    fun httpsAcceptsExplicitFixtureCaAndKeepsTokenInHeader() {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(MockResponse.Builder().body("{\"id\":\"fixture-user\"}").build())
        server.start()
        val client = client(clientTls)
        try {
            client.newCall(request(server)).execute().use { response ->
                assertEquals(200, response.code)
                assertEquals("{\"id\":\"fixture-user\"}", response.body.string())
            }
            val recorded = server.takeRequest()
            assertEquals("Bearer $token", recorded.headers["Authorization"])
            assertNull(recorded.url.query)
            assertFalse(recorded.url.toString().contains(token))
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun httpsRejectsUnknownFixtureCaWithoutLeakingTokenInError() {
        val (serverTls, _) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(MockResponse.Builder().body("should not be read").build())
        server.start()
        val client = OkHttpClient()
        try {
            val failure = runCatching { client.newCall(request(server)).execute() }.exceptionOrNull()
            val causeChain = generateSequence(failure) { it.cause }.toList()
            assertTrue(
                "unknown CA must fail peer verification: $failure",
                causeChain.any { it is SSLHandshakeException || it is SSLPeerUnverifiedException },
            )
            assertFalse(failure.toString().contains(token))
            assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun httpsRejectsHostnameMismatchWithTrustedFixtureCa() {
        val (serverTls, clientTls) = certificates(serverHost = "wronghost")
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(MockResponse.Builder().body("should not be read").build())
        server.start()
        val client = client(clientTls)
        try {
            val failure = runCatching { client.newCall(request(server)).execute() }.exceptionOrNull()
            val causeChain = generateSequence(failure) { it.cause }.toList()
            assertTrue(
                "hostname mismatch must fail peer verification: $failure",
                causeChain.any { it is SSLPeerUnverifiedException },
            )
            assertNull(server.takeRequest(200, TimeUnit.MILLISECONDS))
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun websocketUsesAuthorizationHeaderAndReceivesHello() {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(
            MockResponse.Builder()
                .webSocketUpgrade(object : WebSocketListener() {
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, reason) }
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        webSocket.send("{\"event\":\"hello\"}")
                    }
                })
                .build(),
        )
        server.start()
        val client = client(clientTls)
        try {
            val received = CountDownLatch(1)
            val closed = CountDownLatch(1)
            val message = AtomicReference<String>()
            val failure = AtomicReference<Throwable>()
            val url = server.url("/api/v4/websocket")
                .toString()
                .replaceFirst("https://", "wss://")
            val socket = client.newWebSocket(
                Request.Builder().url(url).header("Authorization", "Bearer $token").build(),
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
            assertNull(failure.get())
            assertEquals("{\"event\":\"hello\"}", message.get())
            val recorded = server.takeRequest()
            assertEquals("Bearer $token", recorded.headers["Authorization"])
            assertNull(recorded.url.query)
            assertFalse(recorded.url.toString().contains(token))
            assertTrue("socket close should be accepted", socket.close(1000, "probe complete"))
            assertTrue("close callback timeout", closed.await(5, TimeUnit.SECONDS))
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun cancellingWebSocketNotifiesListenerAndReleasesLifecycle() {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(
            MockResponse.Builder()
                .webSocketUpgrade(object : WebSocketListener() {})
                .build(),
        )
        server.start()
        val client = client(clientTls)
        try {
            val opened = CountDownLatch(1)
            val cancelled = CountDownLatch(1)
            val socket = client.newWebSocket(
                Request.Builder()
                    .url(server.url("/api/v4/websocket").toString().replaceFirst("https://", "wss://"))
                    .header("Authorization", "Bearer $token")
                    .build(),
                object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        opened.countDown()
                    }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        cancelled.countDown()
                    }
                },
            )
            assertTrue("websocket open timeout", opened.await(5, TimeUnit.SECONDS))
            assertNotNull("server did not receive websocket request", server.takeRequest(1, TimeUnit.SECONDS))
            socket.cancel()
            assertTrue("cancel callback timeout", cancelled.await(5, TimeUnit.SECONDS))
        } finally {
            close(client)
            server.close()
        }
    }

    @Test
    fun cancellingInFlightRequestNotifiesCaller() {
        val (serverTls, clientTls) = certificates()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.enqueue(
            MockResponse.Builder()
                .body("late response")
                .bodyDelay(5, TimeUnit.SECONDS)
                .build(),
        )
        server.start()
        val client = client(clientTls)
        try {
            val failed = CountDownLatch(1)
            val call = client.newCall(request(server))
            call.enqueue(object : okhttp3.Callback {
                override fun onFailure(call: okhttp3.Call, e: java.io.IOException) {
                    failed.countDown()
                }

                override fun onResponse(call: okhttp3.Call, response: Response) {
                    response.close()
                }
            })
            assertNotNull("server did not receive request", server.takeRequest(1, TimeUnit.SECONDS))
            call.cancel()
            assertTrue("cancel callback timeout", failed.await(5, TimeUnit.SECONDS))
            assertTrue(call.isCanceled())
        } finally {
            close(client)
            server.close()
        }
    }
}
