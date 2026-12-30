package io.rustchat.lite.android

import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.URLConnection
import java.security.MessageDigest
import java.util.Collections
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import okhttp3.Call
import okhttp3.CookieJar
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartBody
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okio.Buffer
import okio.BufferedSink
import okio.buffer
import okio.sink
import okio.source
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.fileDownloadPath
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.validateAttachment
import uniffi.rustchat_lite_ffi.validateUploadBatchBytes

internal const val DEFAULT_MAX_RESPONSE_BYTES: Int = 4 * 1024 * 1024
internal const val MAX_DOWNLOAD_SIZE_BYTES: Long = 50L * 1024L * 1024L

internal class AdvancedHttpException(val status: Int, val compatHeader: String? = null, val feature: String? = null) :
    Exception("advanced request failed with status $status")

internal class AdvancedHttpResponseException(val result: HttpResult) :
    Exception("advanced download failed with status ${result.status}")

internal class AdvancedCallHandle {
    private val cancelled = AtomicBoolean(false)
    private val callRef = AtomicReference<Call?>(null)
    private val lock = Any()
    private val hooks = mutableListOf<() -> Unit>()

    val isCancelled: Boolean get() = cancelled.get()

    internal fun attach(call: Call) {
        synchronized(lock) {
            if (cancelled.get()) {
                call.cancel()
            } else {
                callRef.set(call)
            }
        }
    }

    internal fun addCancelHook(hook: () -> Unit) {
        var runNow = false
        synchronized(lock) {
            if (cancelled.get()) runNow = true else hooks.add(hook)
        }
        if (runNow) runCatching { hook() }
    }

    fun cancel() {
        val toRun: List<() -> Unit>
        val call: Call?
        synchronized(lock) {
            if (!cancelled.compareAndSet(false, true)) return
            call = callRef.getAndSet(null)
            toRun = hooks.toList()
            hooks.clear()
        }
        call?.cancel()
        toRun.forEach { runCatching { it() } }
    }
}

internal data class UploadStreamSource(
    val filename: String,
    val sizeBytes: Long,
    val openStream: () -> InputStream,
)

internal data class DownloadedTempFile(val file: File, val sizeBytes: Long)

internal class TempFileCache(
    cacheRoot: File,
    accountKey: String,
    val maxBytes: Long = DEFAULT_MAX_TEMP_BYTES,
) {
    val directory: File = File(cacheRoot, "adv579-${sha256Hex(accountKey).take(20)}")
    private val lock = Any()
    private val protectedPaths = HashSet<String>()

    init {
        directory.mkdirs()
    }

    internal fun protect(file: File) = synchronized(lock) { protectedPaths.add(file.canonicalPath) }
    internal fun unprotect(file: File) = synchronized(lock) { protectedPaths.remove(file.canonicalPath) }

    fun touch(file: File) {
        if (file.isFile) file.setLastModified(System.currentTimeMillis())
        enforceLimit()
    }

    fun enforceLimit(keep: File? = null) = synchronized(lock) {
        if (!directory.isDirectory) return@synchronized
        val files = (directory.listFiles() ?: emptyArray()).filter { it.isFile }.toMutableList()
        var total = files.sumOf { it.length() }
        if (total <= maxBytes) return@synchronized
        val protected = protectedPaths.toSet()
        val keepPath = keep?.canonicalPath
        val candidates = files
            .filter { it.canonicalPath != keepPath && it.canonicalPath !in protected }
            .sortedBy { it.lastModified() }
        for (f in candidates) {
            if (total <= maxBytes) break
            val len = f.length()
            if (f.delete()) total -= len
        }
        if (total > maxBytes) {
            for (f in files.filter { it.exists() && it.canonicalPath != keepPath && it.canonicalPath !in protected }.sortedBy { it.lastModified() }) {
                if (total <= maxBytes) break
                val len = f.length()
                if (f.delete()) total -= len
            }
        }
    }

    fun totalBytes(): Long = synchronized(lock) {
        (directory.listFiles() ?: emptyArray()).filter { it.isFile }.sumOf { it.length() }
    }

    fun clear() {
        synchronized(lock) {
            protectedPaths.clear()
            directory.deleteRecursively()
        }
    }

    companion object {
        const val DEFAULT_MAX_TEMP_BYTES: Long = 32L * 1024L * 1024L

        internal fun sha256Hex(value: String): String =
            MessageDigest.getInstance("SHA-256").digest(value.toByteArray(Charsets.UTF_8))
                .joinToString("") { "%02x".format(it) }
    }
}

internal interface AdvancedTransport {
    val tempCache: TempFileCache
    val activeCallCount: Int
    fun execute(
        method: String,
        path: String,
        body: ByteArray? = null,
        maxResponseBytes: Int = DEFAULT_MAX_RESPONSE_BYTES,
        handle: AdvancedCallHandle? = null,
    ): HttpResult

    fun uploadFile(
        channelId: String,
        source: UploadStreamSource,
        handle: AdvancedCallHandle? = null,
        onProgress: (sent: Long, total: Long) -> Unit = { _, _ -> },
    ): HttpResult

    fun downloadFile(
        fileId: String,
        fileName: String,
        expectedSize: Long,
        handle: AdvancedCallHandle? = null,
        onProgress: (received: Long, max: Long) -> Unit = { _, _ -> },
        maxBytes: Long = MAX_DOWNLOAD_SIZE_BYTES,
    ): DownloadedTempFile

    fun cancelAll()
    fun close()
}

internal class AdvancedMessagingTransport(
    origin: String,
    private val tokenProvider: () -> String?,
    allowInsecureLocal: Boolean = false,
    baseClient: OkHttpClient? = null,
    cacheRoot: File,
    accountKey: String,
    tempCacheMaxBytes: Long = TempFileCache.DEFAULT_MAX_TEMP_BYTES,
) : AdvancedTransport {
    private val originUrl: HttpUrl = canonicalServerOrigin(origin, allowInsecureLocal).trimEnd('/').toHttpUrl()
    private val client: OkHttpClient = (baseClient ?: SHARED_CLIENT).newBuilder()
        .followRedirects(false)
        .followSslRedirects(false)
        .cookieJar(CookieJar.NO_COOKIES)
        .cache(null)
        .retryOnConnectionFailure(false)
        .build()
    private val calls = Collections.synchronizedSet(mutableSetOf<Call>())
    private val handles = Collections.synchronizedSet(mutableSetOf<AdvancedCallHandle>())
    private val closed = AtomicBoolean(false)

    override val tempCache: TempFileCache = TempFileCache(cacheRoot, accountKey, tempCacheMaxBytes)
    override val activeCallCount: Int get() = calls.size

    override fun execute(
        method: String,
        path: String,
        body: ByteArray?,
        maxResponseBytes: Int,
        handle: AdvancedCallHandle?,
    ): HttpResult {
        require(maxResponseBytes in 1..MAX_DOWNLOAD_PREVIEW_BYTES) { "maxResponseBytes out of range" }
        val url = buildUrl(path)
        val request = requestBuilder(url)
            .method(method.uppercase(), body?.toRequestBody(if (body != null) JSON_MEDIA_TYPE else null))
            .build()
        return executeCall(request, maxResponseBytes, handle)
    }

    override fun uploadFile(
        channelId: String,
        source: UploadStreamSource,
        handle: AdvancedCallHandle?,
        onProgress: (sent: Long, total: Long) -> Unit,
    ): HttpResult {
        val validated = validateAttachment(source.filename, source.sizeBytes)
        validateUploadBatchBytes(source.sizeBytes)
        val channel = normalizeCanonicalId(channelId)
        val url = buildUrl("/api/v4/files?channel_id=$channel")
        val fileBody = BoundedUploadBody(source.copy(filename = validated.filename), validated.maxSizeBytes, handle, onProgress)
        val multipart = MultipartBody.Builder()
            .setType(MultipartBody.FORM)
            .addFormDataPart("files", validated.filename, fileBody)
            .build()
        val request = requestBuilder(url).post(multipart).build()
        return executeCall(request, MAX_UPLOAD_RESPONSE_BYTES, handle)
    }

    override fun downloadFile(
        fileId: String,
        fileName: String,
        expectedSize: Long,
        handle: AdvancedCallHandle?,
        onProgress: (received: Long, max: Long) -> Unit,
        maxBytes: Long,
    ): DownloadedTempFile {
        val url = buildUrl(fileDownloadPath(fileId))
        val request = requestBuilder(url).get().build()
        val hardCap = if (maxBytes > 0) minOf(maxBytes, MAX_DOWNLOAD_BYTES) else MAX_DOWNLOAD_BYTES
        if (expectedSize > hardCap) {
            throw BodyTooLargeException(
                minOf(expectedSize, Int.MAX_VALUE.toLong()).toInt(),
                hardCap.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(),
            )
        }
        val maxAllowed = if (expectedSize > 0) minOf(expectedSize, hardCap) else hardCap
        if (handle?.isCancelled == true || closed.get()) throw java.io.InterruptedIOException("download cancelled")
        tempCache.directory.mkdirs()
        val partFile = File(tempCache.directory, ".dl-${System.nanoTime()}.part")
        tempCache.protect(partFile)
        val call = client.newCall(request)
        registerCall(call, handle)
        try {
            if (handle?.isCancelled == true || closed.get()) throw java.io.InterruptedIOException("download cancelled")
            call.execute().use { response ->
                val compat = response.header("x-mm-compat")
                if (response.code !in 200..299) throw AdvancedHttpException(response.code, compat)
                val contentLength = response.header("Content-Length")?.toLongOrNull()
                if (contentLength != null && (contentLength < 0 || contentLength > maxAllowed)) {
                    throw BodyTooLargeException(minOf(contentLength, Int.MAX_VALUE.toLong()).toInt(), maxAllowed.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                }
                val source = response.body.source()
                val sink: BufferedSink = partFile.sink().buffer()
                var total = 0L
                source.use { src ->
                    sink.use { out ->
                        val buffer = Buffer()
                        while (true) {
                            if (handle?.isCancelled == true || closed.get()) throw java.io.InterruptedIOException("download cancelled")
                            val read = src.read(buffer, DOWNLOAD_BUFFER_BYTES.toLong())
                            if (read == -1L) break
                            total += read
                            if (total > maxAllowed) {
                                throw BodyTooLargeException(minOf(total, Int.MAX_VALUE.toLong()).toInt(), maxAllowed.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                            }
                            out.write(buffer, read)
                            onProgress(total, maxAllowed)
                        }
                        out.flush()
                    }
                }
                if (expectedSize > 0 && total != expectedSize) throw IOException("download size mismatch")
                val safeExt = fileName.substringAfterLast('.', "").lowercase()
                    .takeIf { it.length in 1..10 && it.all(Char::isLetterOrDigit) }
                val target = File(tempCache.directory, "${fileId}${safeExt?.let { ".$it" } ?: ".bin"}")
                if (!partFile.renameTo(target)) {
                    if (target.exists()) target.delete()
                    if (!partFile.renameTo(target)) throw IOException("unable to finalize download")
                }
                target.setLastModified(System.currentTimeMillis())
                tempCache.unprotect(partFile)
                tempCache.unprotect(target)
                tempCache.enforceLimit(keep = target)
                return DownloadedTempFile(target, total)
            }
        } catch (t: Throwable) {
            partFile.delete()
            throw t
        } finally {
            unregisterCall(call, handle)
            tempCache.unprotect(partFile)
        }
    }

    internal fun buildUrl(path: String): HttpUrl {
        require(path.startsWith("/api/v4/")) { "path must be a relative /api/v4/ path" }
        require(!path.startsWith("//") && !path.contains('\\') && !path.contains("://")) { "non-relative path rejected" }
        require(path.none { it.isISOControl() || it.isWhitespace() }) { "path contains invalid characters" }
        val pathOnly = path.substringBefore('?').removePrefix("/api/v4/")
        require(pathOnly.split('/').none { it == "." || it == ".." }) { "dot path segments rejected" }
        require(!path.contains("%2e", ignoreCase = true) && !path.contains("%2f", ignoreCase = true)) { "encoded path separators or dot segments rejected" }
        val url = "$originUrl".trimEnd('/') + path
        val parsed = url.toHttpUrl()
        require(
            parsed.scheme == originUrl.scheme && parsed.host == originUrl.host && parsed.port == originUrl.port &&
                parsed.username.isEmpty() && parsed.password.isEmpty(),
        ) { "cross-origin URL rejected" }
        require(parsed.encodedPath.startsWith("/api/v4/")) { "path must stay under /api/v4/" }
        return parsed
    }

    private fun requestBuilder(url: HttpUrl): Request.Builder {
        if (url.scheme != originUrl.scheme || url.host != originUrl.host || url.port != originUrl.port ||
            url.username.isNotEmpty() || url.password.isNotEmpty()
        ) throw IllegalArgumentException("cross-origin request rejected")
        val builder = Request.Builder().url(url)
            .header("Accept", "application/json")
            .header("Cache-Control", "no-store")
        val token = tokenProvider()
        if (token != null) {
            require(token.isNotEmpty() && token.length <= 4096 && token.all { it.code in 0x21..0x7e }) { "invalid bearer token" }
            builder.header("Authorization", "Bearer $token")
        }
        return builder
    }

    private fun executeCall(request: Request, maxResponseBytes: Int, handle: AdvancedCallHandle?): HttpResult {
        if (handle?.isCancelled == true || closed.get()) throw java.io.InterruptedIOException("request cancelled")
        val call = client.newCall(request)
        registerCall(call, handle)
        try {
            return call.execute().use { response ->
                val resultHeaders = ArrayList<Pair<String, String>>(response.headers.size)
                for (i in 0 until response.headers.size) {
                    val name = response.headers.name(i)
                    if (!name.equals("Set-Cookie", true) && !name.equals("Set-Cookie2", true)) {
                        resultHeaders.add(name to response.headers.value(i))
                    }
                }
                if (response.code in 300..399) return@use HttpResult(response.code, resultHeaders, ByteArray(0))
                val max = maxResponseBytes
                val contentLength = response.header("Content-Length")?.toLongOrNull()
                if (contentLength != null && contentLength > max) {
                    throw BodyTooLargeException(minOf(contentLength, Int.MAX_VALUE.toLong()).toInt(), max)
                }
                val out = java.io.ByteArrayOutputStream(minOf(max, 8192))
                val input = response.body.byteStream()
                val buffer = ByteArray(8192)
                var total = 0L
                while (true) {
                    val n = input.read(buffer)
                    if (n == -1) break
                    total += n
                    if (total > max) throw BodyTooLargeException(minOf(total, Int.MAX_VALUE.toLong()).toInt(), max)
                    out.write(buffer, 0, n)
                }
                HttpResult(response.code, resultHeaders, out.toByteArray())
            }
        } finally {
            unregisterCall(call, handle)
        }
    }

    private fun registerCall(call: Call, handle: AdvancedCallHandle?) {
        calls.add(call)
        if (handle != null) {
            handles.add(handle)
            handle.attach(call)
        }
    }

    private fun unregisterCall(call: Call, handle: AdvancedCallHandle?) {
        calls.remove(call)
        if (handle != null) handles.remove(handle)
    }

    override fun cancelAll() {
        handles.toList().forEach { it.cancel() }
        calls.toList().forEach { it.cancel() }
    }

    override fun close() {
        if (closed.compareAndSet(false, true)) {
            cancelAll()
            tempCache.clear()
            client.connectionPool.evictAll()
        }
    }

    private class BoundedUploadBody(
        private val source: UploadStreamSource,
        private val hardCapBytes: Long,
        private val handle: AdvancedCallHandle?,
        private val onProgress: (Long, Long) -> Unit,
    ) : RequestBody() {
        override fun contentType(): MediaType? =
            URLConnection.guessContentTypeFromName(source.filename)?.toMediaType() ?: OCTET_STREAM_MEDIA_TYPE

        override fun contentLength(): Long = source.sizeBytes

        override fun writeTo(sink: BufferedSink) {
            if (source.sizeBytes <= 0 || source.sizeBytes > hardCapBytes) throw IOException("invalid upload size")
            val input: InputStream = source.openStream()
            handle?.addCancelHook { runCatching { input.close() } }
            var total = 0L
            try {
                input.use { stream ->
                    val buffer = ByteArray(32 * 1024)
                    while (true) {
                        if (handle?.isCancelled == true) throw java.io.InterruptedIOException("upload cancelled")
                        val n = stream.read(buffer)
                        if (n == -1) break
                        total += n
                        if (total > source.sizeBytes || total > hardCapBytes) throw UploadSizeExceededException(total, minOf(source.sizeBytes, hardCapBytes))
                        sink.write(buffer, 0, n)
                        onProgress(total, source.sizeBytes)
                    }
                }
                if (total != source.sizeBytes) throw IOException("upload stream ended early")
            } finally {
                runCatching { input.close() }
            }
        }
    }

    internal class UploadSizeExceededException(val actual: Long, val declared: Long) :
        IOException("upload stream exceeded declared size")

    private companion object {
        val JSON_MEDIA_TYPE: MediaType = "application/json; charset=utf-8".toMediaType()
        val OCTET_STREAM_MEDIA_TYPE: MediaType = "application/octet-stream".toMediaType()
        val SHARED_CLIENT: OkHttpClient = defaultClient()
        const val MAX_UPLOAD_RESPONSE_BYTES: Int = 256 * 1024
        const val MAX_DOWNLOAD_PREVIEW_BYTES: Int = 16 * 1024 * 1024
        const val MAX_DOWNLOAD_BYTES: Long = 50L * 1024L * 1024L
        const val DOWNLOAD_BUFFER_BYTES: Int = 32 * 1024

        fun defaultClient(): OkHttpClient = OkHttpClient.Builder()
            .followRedirects(false)
            .followSslRedirects(false)
            .cookieJar(CookieJar.NO_COOKIES)
            .cache(null)
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(20, TimeUnit.SECONDS)
            .writeTimeout(20, TimeUnit.SECONDS)
            .callTimeout(90, TimeUnit.SECONDS)
            .retryOnConnectionFailure(false)
            .build()
    }
}

private fun normalizeCanonicalId(value: String): String = normalizeId(value)
