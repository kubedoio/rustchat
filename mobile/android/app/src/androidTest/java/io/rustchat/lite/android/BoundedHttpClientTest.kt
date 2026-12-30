package io.rustchat.lite.android

import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayOutputStream
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPOutputStream
import javax.net.ssl.SSLHandshakeException
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.CookieJar
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import okio.Buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class BoundedHttpClientTest {
    private val token = "fixture-bearer-token-never-in-url"

    private fun close(client: OkHttpClient) {
        client.dispatcher.cancelAll()
        client.connectionPool.evictAll()
        client.dispatcher.executorService.shutdown()
    }

    private fun url(server: MockWebServer) = server.url("/api/v4/users/me").toString()

    @Test
    fun bearerHeaderNeverInUrlAndCookiesDisabledAndRedirectsNotFollowed() {
        val server = MockWebServer()
        server.start()
        server.enqueue(MockResponse.Builder().setHeader("Set-Cookie", "session=evil; HttpOnly").body("{\"ok\":1}").build())
        server.enqueue(MockResponse.Builder().body("{\"ok\":2}").build())
        server.enqueue(MockResponse.Builder().setHeader("Set-Cookie2", "p=1").body("{}").build())
        server.enqueue(MockResponse.Builder().code(302).setHeader("Location", server.url("/redirected").toString()).body("redirect").build())
        val base = BoundedHttpClient.defaultClient()
        try {
            val http = BoundedHttpClient(base)
            val first = http.get(url(server), token, 65536)
            assertEquals(200, first.status)
            assertEquals("{\"ok\":1}", String(first.body, Charsets.UTF_8))
            assertNull(first.header("Set-Cookie"))
            assertNull(first.header("set-cookie2"))
            val r1 = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertEquals("Bearer $token", r1.headers["Authorization"])
            assertFalse(r1.url.toString().contains(token))
            assertNull(r1.headers["Cookie"])

            assertEquals(200, http.get(url(server), null, 65536).status)
            val r2 = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertNull(r2.headers["Cookie"])
            assertNull(r2.headers["Authorization"])

            val posted = http.postJson(url(server), token, "{\"a\":1}".toByteArray(), 65536)
            assertEquals(200, posted.status)
            assertNull(posted.header("set-cookie2"))
            val rPost = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertEquals("Bearer $token", rPost.headers["Authorization"])
            assertTrue(rPost.headers["Content-Type"]!!.startsWith("application/json"))
            assertEquals("{\"a\":1}", rPost.body!!.utf8())
            assertFalse(rPost.url.toString().contains(token))

            val before = server.requestCount
            val redirect = http.get(url(server), token, 65536)
            assertEquals(302, redirect.status)
            assertTrue(redirect.body.isEmpty())
            assertEquals(before + 1, server.requestCount)
            assertEquals("/api/v4/users/me", server.takeRequest(5, TimeUnit.SECONDS)!!.url.encodedPath)
            assertNull(server.takeRequest(250, TimeUnit.MILLISECONDS))
        } finally { close(base); server.close() }
    }

    @Test
    fun bodyByteCapExactBoundaryAndContentLengthEarlyRejectAndGzipInflationCap() {
        val server = MockWebServer()
        server.start()
        val big = ByteArray(100_000) { 'b'.code.toByte() }
        server.enqueue(MockResponse.Builder().body(Buffer().write(ByteArray(65_536))).build())
        server.enqueue(MockResponse.Builder().body(Buffer().write(ByteArray(65_537))).build())
        server.enqueue(MockResponse.Builder().body(Buffer().write(big)).build())
        server.enqueue(MockResponse.Builder().chunkedBody(Buffer().write(ByteArray(70_000)), 1024).build())
        val gz = ByteArrayOutputStream()
        GZIPOutputStream(gz).use { it.write(ByteArray(200_000) { 'a'.code.toByte() }) }
        assertTrue(gz.size() < 1024)
        server.enqueue(MockResponse.Builder().setHeader("Content-Encoding", "gzip").body(Buffer().write(gz.toByteArray())).build())
        server.enqueue(MockResponse.Builder().body(Buffer().write(ByteArray(1025))).build())
        val base = BoundedHttpClient.defaultClient()
        try {
            val http = BoundedHttpClient(base)
            assertEquals(65_536, http.get(url(server), token, 65_536).body.size)
            val over = expectTooLarge { http.get(url(server), token, 65_536) }
            assertEquals(65_536, over.max)
            assertEquals(65_537, over.actual)
            val clReject = expectTooLarge { http.get(url(server), token, 65_536) }
            assertEquals(65_536, clReject.max)
            assertEquals(100_000, clReject.actual)
            assertEquals(65_536, expectTooLarge { http.get(url(server), token, 65_536) }.max)
            assertEquals(65_536, expectTooLarge { http.get(url(server), token, 65_536) }.max)
            assertEquals(1024, expectTooLarge { http.get(url(server), token, 1024) }.max)
            try {
                http.execute(Request.Builder().url("https://user:" + String(byteArrayOf(112, 97, 115, 115)) + "@localhost/api").build(), 1024)
                throw AssertionError("URL userinfo accepted")
            } catch (expected: IllegalArgumentException) { /* userinfo rejected */ }
        } finally { close(base); server.close() }
    }

    private fun expectTooLarge(block: () -> Unit): BodyTooLargeException {
        try { block() } catch (e: BodyTooLargeException) { return e }
        throw AssertionError("expected BodyTooLargeException")
    }

    @Test
    fun hostnameVerifierTokensAndMaxBytesValidationAndHeaderLookup() {
        val server = MockWebServer()
        server.start()
        server.enqueue(MockResponse.Builder().setHeader("X-Mixed", "v").body("hi").build())
        val base = BoundedHttpClient.defaultClient()
        try {
            val http = BoundedHttpClient(base)
            assertEquals(OkHttpClient.Builder().build().hostnameVerifier.javaClass, base.hostnameVerifier.javaClass)
            assertEquals("v", http.get(url(server), null, 16).header("x-mixed"))
            listOf("", "Bearer x", "a\r\nb", "t\u00f6k", "a".repeat(4097)).forEach { t -> assertThrows(IllegalArgumentException::class.java) { http.get(url(server), t) } }
            listOf(0, -1, 4 * 1024 * 1024 + 1).forEach { m -> assertThrows(IllegalArgumentException::class.java) { http.get(url(server), null, m) } }
        } finally { close(base); server.close() }
    }

    @Test
    fun defaultClientUsesOsTrustAndRejectsUnknownSelfSignedCa() {
        val cert = HeldCertificate.Builder().addSubjectAlternativeName("localhost").build()
        val tls = HandshakeCertificates.Builder().heldCertificate(cert).build()
        val server = MockWebServer()
        server.useHttps(tls.sslSocketFactory())
        server.start()
        server.enqueue(MockResponse.Builder().body("{\"ok\":true}").build())
        val prod = BoundedHttpClient.defaultClient()
        try {
            assertEquals(CookieJar.NO_COOKIES, prod.cookieJar)
            assertFalse(prod.followRedirects || prod.followSslRedirects || prod.retryOnConnectionFailure)
            assertNull(prod.cache)
            assertEquals(30_000, prod.callTimeoutMillis)
            val failure = try {
                BoundedHttpClient(prod).get("https://localhost:${server.port}/api/v4/users/me", token, 65536)
                null
            } catch (t: Throwable) { t }
            assertTrue("expected SSLHandshakeException, got $failure", isSslHandshake(failure))

            val context = InstrumentationRegistry.getInstrumentation().targetContext
            assertEquals(PackageManager.PERMISSION_GRANTED, context.checkPermission(
                android.Manifest.permission.INTERNET, android.os.Process.myPid(), android.os.Process.myUid()))
            assertEquals(0, context.applicationInfo.flags and ApplicationInfo.FLAG_ALLOW_BACKUP)
        } finally { close(prod); server.close() }
    }

    private fun isSslHandshake(t: Throwable?): Boolean =
        t != null && (t is SSLHandshakeException || isSslHandshake(t.cause))

    @Test
    fun tlsWithFixtureCaWorksWhenExplicitlyInjectedInTestOnly() {
        val ca = HeldCertificate.Builder().certificateAuthority(0).build()
        val cert = HeldCertificate.Builder().signedBy(ca).addSubjectAlternativeName("localhost").build()
        val serverTls = HandshakeCertificates.Builder().heldCertificate(cert, ca.certificate).build()
        val clientTls = HandshakeCertificates.Builder().addTrustedCertificate(ca.certificate).build()
        val server = MockWebServer()
        server.useHttps(serverTls.sslSocketFactory())
        server.start()
        server.enqueue(MockResponse.Builder().body("{\"id\":\"fixture-user\"}").build())
        val custom = OkHttpClient.Builder()
            .sslSocketFactory(clientTls.sslSocketFactory(), clientTls.trustManager)
            .callTimeout(5, TimeUnit.SECONDS).build()
        try {
            val result = BoundedHttpClient(custom).get(url(server).replace("http://", "https://"), token, 65536)
            assertEquals(200, result.status)
            val recorded = server.takeRequest(5, TimeUnit.SECONDS)!!
            assertEquals("Bearer $token", recorded.headers["Authorization"])
            assertFalse(recorded.url.toString().contains(token))
        } finally { close(custom); server.close() }
    }
}
