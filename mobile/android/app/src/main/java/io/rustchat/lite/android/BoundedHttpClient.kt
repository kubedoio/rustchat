package io.rustchat.lite.android

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.util.concurrent.TimeUnit
import okhttp3.CookieJar
import okhttp3.Headers
import okhttp3.MediaType
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

internal data class HttpResult(val status: Int, val headers: List<Pair<String, String>>, val body: ByteArray) {
    fun header(name: String): String? = headers.firstOrNull { it.first.equals(name, ignoreCase = true) }?.second
}

internal class BodyTooLargeException(val actual: Int, val max: Int) :
    IOException("response body exceeds cap ($actual of $max bytes)")

// Blocking: run on a background dispatcher. Callers classify non-2xx (including 3xx) themselves;
// IOException and InterruptedIOException propagate unwrapped for timeout/cancellation distinction.
internal class BoundedHttpClient(private val client: OkHttpClient = defaultClient()) {
    internal fun execute(request: Request, maxBytes: Int = MAX_BODY_BYTES): HttpResult {
        require(maxBytes in 1..MAX_BODY_BYTES) { "maxBytes out of range" }
        require(request.url.username.isEmpty() && request.url.password.isEmpty()) { "URL userinfo forbidden" }
        return client.newCall(request).execute().use { response ->
            val headers = safeHeaders(response.headers)
            if (response.code in 300..399) {
                HttpResult(response.code, headers, ByteArray(0))
            } else {
                val contentLength = response.header("Content-Length")?.toLongOrNull()
                if (contentLength != null && contentLength > maxBytes) {
                    throw BodyTooLargeException(minOf(contentLength, Int.MAX_VALUE.toLong()).toInt(), maxBytes)
                }
                val input = response.body.byteStream()
                val buffer = ByteArray(8192)
                val out = ByteArrayOutputStream(minOf(maxBytes, 8192))
                var total = 0L
                while (true) {
                    val read = input.read(buffer)
                    if (read == -1) break
                    total += read
                    if (total > maxBytes) throw BodyTooLargeException(minOf(total, Int.MAX_VALUE.toLong()).toInt(), maxBytes)
                    out.write(buffer, 0, read)
                }
                HttpResult(response.code, headers, out.toByteArray())
            }
        }
    }

    fun get(url: String, token: String? = null, maxBytes: Int = MAX_BODY_BYTES): HttpResult =
        execute(requestBuilder(url, token).get().build(), maxBytes)

    fun postJson(url: String, token: String?, jsonBody: ByteArray, maxBytes: Int = MAX_BODY_BYTES): HttpResult =
        execute(requestBuilder(url, token).post(jsonBody.toRequestBody(JSON_MEDIA_TYPE)).build(), maxBytes)

    private fun requestBuilder(url: String, token: String?): Request.Builder {
        val builder = Request.Builder().url(url)
            .header("Accept", "application/json").header("Cache-Control", "no-store")
        if (token != null) {
            require(token.length in 1..4096 && token.all { it.code in 0x21..0x7e }) { "invalid bearer token" }
            builder.header("Authorization", "Bearer $token")
        }
        return builder
    }

    private fun safeHeaders(headers: Headers): List<Pair<String, String>> {
        val out = ArrayList<Pair<String, String>>(headers.size)
        for (i in 0 until headers.size) {
            val name = headers.name(i)
            if (!name.equals("Set-Cookie", true) && !name.equals("Set-Cookie2", true)) out.add(name to headers.value(i))
        }
        return out
    }

    companion object {
        // Hard ceiling matches MAX_PAGE_BYTES (4 MiB); endpoints pass smaller per-call caps (e.g. 64 KiB).
        const val MAX_BODY_BYTES: Int = 4 * 1024 * 1024
        private val JSON_MEDIA_TYPE: MediaType = "application/json; charset=utf-8".toMediaType()

        // OS default trust only; no cookies, disk cache, or redirects. Disabling retryOnConnectionFailure
        // prevents silent re-sends of non-idempotent POSTs; retries belong to sync with the same client_msg_id.
        fun defaultClient(): OkHttpClient = OkHttpClient.Builder()
            .followRedirects(false).followSslRedirects(false).cookieJar(CookieJar.NO_COOKIES).cache(null)
            .connectTimeout(10, TimeUnit.SECONDS).readTimeout(15, TimeUnit.SECONDS)
            .writeTimeout(15, TimeUnit.SECONDS).callTimeout(30, TimeUnit.SECONDS)
            .retryOnConnectionFailure(false).build()
    }
}
