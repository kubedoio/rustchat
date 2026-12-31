package io.rustchat.lite.android

import java.util.concurrent.TimeUnit
import okhttp3.CookieJar
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import uniffi.rustchat_lite_ffi.canonicalServerOrigin

internal interface PushHttpTransport {
    fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult
}

// 2xx only; 2xx carrying x-mm-compat: unsupported fails closed like all other v4 requests.
internal fun isPushHttpSuccess(res: HttpResult): Boolean = runCatching {
    !uniffi.rustchat_lite_ffi.isUnsupportedApiError(res.status.toLong(), res.header("x-mm-compat")) &&
        uniffi.rustchat_lite_ffi.classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat")).ok
}.getOrDefault(false)

internal class StrictPushHttpTransport(
    private val allowInsecureLocal: Boolean = false,
    baseClient: OkHttpClient = BoundedHttpClient.defaultClient(),
) : PushHttpTransport {
    private val baseClient: OkHttpClient = baseClient.newBuilder()
        .followRedirects(false).followSslRedirects(false)
        .cookieJar(CookieJar.NO_COOKIES).cache(null).retryOnConnectionFailure(false)
        .build()
    private val normalClient: OkHttpClient = this.baseClient.newBuilder().callTimeout(12, TimeUnit.SECONDS).build()
    private val detachClient: OkHttpClient = this.baseClient.newBuilder().callTimeout(5, TimeUnit.SECONDS).build()

    override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
        val verb = method.uppercase()
        require(verb in setOf("GET", "PUT", "POST", "DELETE")) { "method rejected" }
        require(body == null || verb != "GET") { "GET body rejected" }
        val originUrl: HttpUrl = canonicalServerOrigin(origin, allowInsecureLocal).trimEnd('/').toHttpUrl()
        require(path.startsWith("/api/v4/") && !path.startsWith("//") && !path.contains('\\') && !path.contains("://")) { "path must be relative /api/v4/" }
        require(path.none { it.isISOControl() || it.isWhitespace() }) { "invalid path characters" }
        require(path.substringBefore('?').removePrefix("/api/v4/").split('/').none { it == "." || it == ".." }) { "dot segments rejected" }
        require(!path.contains("%2e", ignoreCase = true) && !path.contains("%2f", ignoreCase = true)) { "encoded separators rejected" }
        val url = ("$originUrl".trimEnd('/') + path).toHttpUrl()
        require(url.scheme == originUrl.scheme && url.host == originUrl.host && url.port == originUrl.port && url.username.isEmpty() && url.password.isEmpty()) {
            "cross-origin URL rejected"
        }
        val builder = Request.Builder().url(url)
            .header("Accept", "application/json").header("Cache-Control", "no-store")
            .method(verb, body?.toRequestBody(JSON_MEDIA_TYPE))
        if (bearerToken != null) {
            require(bearerToken.isNotEmpty() && bearerToken.length <= 4096 && bearerToken.all { it.code in 0x21..0x7e }) { "invalid bearer token" }
            builder.header("Authorization", "Bearer $bearerToken")
        }
        val client = if (verb == "DELETE") detachClient else normalClient
        return BoundedHttpClient(client).execute(builder.build(), maxBytes)
    }

    private companion object {
        val JSON_MEDIA_TYPE = "application/json; charset=utf-8".toMediaType()
    }
}
