package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayInputStream
import java.io.File
import java.io.InputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import okio.Buffer
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.normalizeId

@RunWith(AndroidJUnit4::class)
class AdvancedMessagingTransportTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val token = "transport-test-bearer-token"
    private val teamId = normalizeId("t".repeat(26))
    private val channelId = normalizeId("c".repeat(26))
    private val servers = mutableListOf<MockWebServer>()
    private val clients = mutableListOf<OkHttpClient>()

    @After fun tearDown() {
        for (s in servers) runCatching { s.close() }
        for (c in clients) {
            runCatching { c.dispatcher.cancelAll() }
            runCatching { c.connectionPool.evictAll() }
            runCatching { c.dispatcher.executorService.shutdown() }
        }
        servers.clear(); clients.clear()
        File(context.cacheDir, "transport-test-temp").deleteRecursively()
    }

    private fun server(): MockWebServer = MockWebServer().also { it.start(); servers.add(it) }
    private fun origin(s: MockWebServer) = s.url("/").toString().trimEnd('/')
    private fun client(): OkHttpClient = OkHttpClient.Builder().build().also { clients.add(it) }
    private fun transport(s: MockWebServer, cacheRoot: File = File(context.cacheDir, "transport-test-temp"), maxCache: Long = TempFileCache.DEFAULT_MAX_TEMP_BYTES): AdvancedMessagingTransport {
        return AdvancedMessagingTransport(origin(s), { token }, true, client(), cacheRoot, "acct-test", maxCache)
    }

    @Test fun bearerOnlySameOriginAndCrossOriginRedirectNeverFollowed() {
        val a = server(); val b = server()
        a.enqueue(MockResponse.Builder().code(302).setHeader("Location", b.url("/api/v4/users/me").toString()).body("redirect").build())
        val t = transport(a)
        try {
            val res = t.execute("GET", "/api/v4/users/me")
            assertEquals(302, res.status)
            assertTrue(res.body.isEmpty())
            val r = a.takeRequest(3, TimeUnit.SECONDS)!!
            assertEquals("Bearer $token", r.headers["Authorization"])
            assertFalse(r.target.contains(token))
            assertTrue(t.activeCallCount == 0)
            assertNull("redirect target server must receive zero requests", b.takeRequest(400, TimeUnit.MILLISECONDS))
            assertEquals(0, b.requestCount)

            val badPaths = listOf(
                "http://evil.example/api/v4/users/me",
                "//evil.example/api/v4/users/me",
                "/api/v4/files\\evil",
                "/api/v4/../users/me",
                "/api/v4/users me",
            )
            val before = a.requestCount
            for (p in badPaths) {
                try { t.execute("GET", p); fail("expected rejection for $p") } catch (_: IllegalArgumentException) {}
            }
            assertEquals(before, a.requestCount)
        } finally { t.close() }
    }

    @Test fun responseByteCapsEnforcedForContentLengthAndChunked() {
        val s = server()
        s.enqueue(MockResponse.Builder().setHeader("Content-Length", "70000").body(Buffer().write(ByteArray(70_000))).build())
        s.enqueue(MockResponse.Builder().chunkedBody(Buffer().write(ByteArray(70_000)), 1024).build())
        val t = transport(s)
        try {
            for (i in 0 until 2) {
                try { t.execute("GET", "/api/v4/users/me", maxResponseBytes = 65_536); fail("expected BodyTooLargeException") }
                catch (e: BodyTooLargeException) { assertEquals(65_536, e.max) }
            }
        } finally { t.close() }
    }

    @Test fun multipartUploadUsesFilesFieldQueryChannelIdAndSafeBasename() {
        val s = server()
        s.enqueue(MockResponse.Builder().code(201).body("""{"file_infos":[],"client_ids":[]}""").build())
        val t = transport(s)
        val content = "hello attachment".toByteArray()
        try {
            val res = t.uploadFile(channelId, UploadStreamSource("../notes.txt", content.size.toLong()) { ByteArrayInputStream(content) })
            assertEquals(201, res.status)
            val req = s.takeRequest(3, TimeUnit.SECONDS)!!
            assertEquals("POST", req.method)
            assertEquals("/api/v4/files", req.url.encodedPath)
            assertEquals(channelId, req.url.queryParameter("channel_id"))
            assertEquals("Bearer $token", req.headers["Authorization"])
            assertTrue(req.headers["Content-Type"].orEmpty().startsWith("multipart/form-data"))
            val body = req.body?.utf8().orEmpty()
            assertTrue(body.contains("name=\"files\"; filename=\"notes.txt\""))
            assertTrue(body.contains("hello attachment"))
            assertFalse(req.target.contains(token))
        } finally { t.close() }
    }

    @Test fun lyingStreamSizeAbortsAndOversizeBadExtensionNeverHitNetwork() {
        val s = server()
        val t = transport(s)
        try {
            try {
                t.uploadFile(channelId, UploadStreamSource("note.txt", 100L) { ByteArrayInputStream(ByteArray(50_000) { 'x'.code.toByte() }) })
                fail("expected lying stream failure")
            } catch (_: Exception) { }
            Thread.sleep(200)
            assertEquals(0, t.activeCallCount)
            for (f in t.tempCache.directory.listFiles().orEmpty()) assertFalse(f.name.endsWith(".part"))

            val before = s.requestCount
            val bad = listOf(
                UploadStreamSource("evil.svg", 100L) { ByteArrayInputStream(ByteArray(100)) },
                UploadStreamSource("evil.exe", 100L) { ByteArrayInputStream(ByteArray(100)) },
                UploadStreamSource("doc.docx", 100L) { ByteArrayInputStream(ByteArray(100)) },
                UploadStreamSource("big.png", 11L * 1024L * 1024L) { ByteArrayInputStream(ByteArray(16)) },
                UploadStreamSource("zero.txt", 0L) { ByteArrayInputStream(ByteArray(0)) },
            )
            for (src in bad) {
                try { t.uploadFile(channelId, src); fail("expected pre-network rejection for ${src.filename}") }
                catch (_: Exception) {}
            }
            assertEquals(before, s.requestCount)
        } finally { t.close() }
    }

    @Test fun uploadCancellationCancelsCallAndLeavesNoPartials() {
        val s = server()
        s.enqueue(MockResponse.Builder().code(201).bodyDelay(5, TimeUnit.SECONDS).body("{}").build())
        val t = transport(s)
        val handle = AdvancedCallHandle()
        val progress = CountDownLatch(1)
        val result = AtomicReference<Throwable?>(null)
        val content = ByteArray(2 * 1024 * 1024) { (it % 127).toByte() }
        try {
            val worker = Thread {
                try {
                    t.uploadFile(channelId, UploadStreamSource("big.zip", content.size.toLong()) { ByteArrayInputStream(content) }, handle) { _, _ -> progress.countDown() }
                } catch (e: Throwable) { result.set(e) }
            }
            worker.start()
            assertTrue(progress.await(5, TimeUnit.SECONDS))
            handle.cancel()
            worker.join(5_000)
            assertFalse("upload worker must stop after cancel", worker.isAlive)
            assertTrue(handle.isCancelled)
            assertEquals(0, t.activeCallCount)
            assertTrue(t.tempCache.totalBytes() == 0L)
            assertTrue(t.tempCache.directory.listFiles().isNullOrEmpty())
        } finally { handle.cancel(); t.close() }
    }

    @Test fun downloadCapAbortDeletesPartialAndLruAndAccountClearPurgeFiles() {
        val s = server()
        val big = ByteArray(4096) { 7 }
        s.enqueue(MockResponse.Builder().chunkedBody(Buffer().write(big), 512).build())
        val t = transport(s, maxCache = 100)
        try {
            try {
                t.downloadFile(normalizeId("f".repeat(26)), "big.zip", expectedSize = 1024L)
                fail("expected download cap abort")
            } catch (_: BodyTooLargeException) { }
            assertTrue("no partial download file may remain", t.tempCache.directory.listFiles().isNullOrEmpty())

            val dir = t.tempCache.directory
            val f1 = File(dir, "oldest.bin").apply { writeBytes(ByteArray(40) { 1 }); setLastModified(1_000_000L) }
            val f2 = File(dir, "middle.bin").apply { writeBytes(ByteArray(40) { 2 }); setLastModified(2_000_000L) }
            val f3 = File(dir, "newest.bin").apply { writeBytes(ByteArray(40) { 3 }); setLastModified(3_000_000L) }
            t.tempCache.enforceLimit()
            assertFalse("oldest file evicted first", f1.exists())
            assertTrue(f2.exists() && f3.exists())
            assertTrue(t.tempCache.totalBytes() <= 100L)

            s.enqueue(MockResponse.Builder().body(Buffer().write(ByteArray(30) { 9 })).build())
            val d4 = t.downloadFile(normalizeId("4".repeat(26)), "keep.txt", expectedSize = 30L)
            val fidDir = d4.file.parentFile!!
            assertTrue(d4.file.exists())
            t.cancelAll()
            t.tempCache.clear()
            assertFalse("account temp file deleted on clear", d4.file.exists())
            assertFalse("account temp directory removed on clear", fidDir.exists())
        } finally { t.close() }
    }

    @Test fun downloadNon2xxThrowsTypedStatusAndLeavesNoFile() {
        val s = server()
        s.enqueue(MockResponse.Builder().code(403).body("forbidden").build())
        s.enqueue(MockResponse.Builder().code(501).setHeader("x-mm-compat", "unsupported").body("unsupported").build())
        val t = transport(s)
        try {
            try { t.downloadFile(normalizeId("9".repeat(26)), "secret.pdf", 100L); fail("expected 403") }
            catch (e: AdvancedHttpException) { assertEquals(403, e.status) }
            try { t.downloadFile(normalizeId("9".repeat(26)), "secret.pdf", 100L); fail("expected 501") }
            catch (e: AdvancedHttpException) { assertEquals(501, e.status) }
            assertTrue(t.tempCache.directory.listFiles().isNullOrEmpty())
        } finally { t.close() }
    }

    @Test fun protectedPartFilesSurviveEvenSecondPassEvictionUnderPressure() {
        val s = server()
        val t = transport(s, maxCache = 100)
        try {
            val dir = t.tempCache.directory
            dir.mkdirs()
            val part = File(dir, "inflight.part").apply { writeBytes(ByteArray(200) { 5 }); setLastModified(1_000L) }
            val loose = File(dir, "loose.bin").apply { writeBytes(ByteArray(40) { 1 }); setLastModified(2_000L) }
            t.tempCache.protect(part)
            t.tempCache.enforceLimit()
            assertTrue("protected in-flight .part must never be evicted by fallback loop", part.exists())
            assertFalse("unprotected cache file should be evicted under pressure", loose.exists())
            t.tempCache.unprotect(part)
            t.tempCache.enforceLimit()
            assertFalse(part.exists())
        } finally { t.close() }
    }

    @Test fun encodedDotSegmentsAndSlashesRejectedAndExpectedAboveMaxBytesRejectedEarly() {
        val s = server()
        val t = transport(s)
        try {
            val before = s.requestCount
            val bad = listOf(
                "/api/v4/files/%2e%2e/config",
                "/api/v4/files/%2E%2E/config",
                "/api/v4/files/a%2Fb",
                "/api/v4/%2e%2e/%2e%2e/users/me",
                "/api/v4/files/%2e%2e%2fconfig",
            )
            for (p in bad) {
                try { t.execute("GET", p); fail("expected rejection for $p") } catch (_: IllegalArgumentException) {}
            }
            assertEquals(before, s.requestCount)
            assertEquals("/api/v4/posts/search", t.buildUrl("/api/v4/posts/search").encodedPath)

            s.enqueue(MockResponse.Builder().body(Buffer().write(ByteArray(10))).build())
            try {
                t.downloadFile(normalizeId("8".repeat(26)), "x.bin", expectedSize = 100L, maxBytes = 50L)
                fail("expected expectedSize > maxBytes rejection")
            } catch (e: BodyTooLargeException) { assertEquals(50, e.max) }
            assertTrue(t.tempCache.directory.listFiles().isNullOrEmpty())
        } finally { t.close() }
    }

    @Test fun alreadyCancelledHandleSendsZeroRequests() {
        val s = server()
        val t = transport(s)
        val h = AdvancedCallHandle()
        h.cancel()
        try {
            try { t.execute("GET", "/api/v4/users/me", handle = h); fail("expected cancelled") } catch (_: Exception) {}
            assertEquals(0, s.requestCount)
        } finally { t.close() }
    }
}
