package io.rustchat.lite.android

import java.io.IOException
import java.util.UUID
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import uniffi.rustchat_lite_ffi.*

internal interface MessagingTransport {
    fun get(url: String, token: String?): HttpResult
    fun post(url: String, token: String?, body: ByteArray): HttpResult
    fun put(url: String, token: String?, body: ByteArray): HttpResult
    fun delete(url: String, token: String?): HttpResult
}
internal class OkHttpMessagingTransport(private val http: BoundedHttpClient = BoundedHttpClient()) : MessagingTransport {
    override fun get(url: String, token: String?) = http.get(url, token)
    override fun post(url: String, token: String?, body: ByteArray) = http.postJson(url, token, body)
    override fun put(url: String, token: String?, body: ByteArray) = send(Request.Builder().url(url).method("PUT", body.toRequestBody(JSON)).build(), token)
    override fun delete(url: String, token: String?) = send(Request.Builder().url(url).method("DELETE", null).build(), token)
    private fun send(req: Request, token: String?): HttpResult {
        val b = req.newBuilder().header("Accept", "application/json"); if (token != null) b.header("Authorization", "Bearer $token")
        return http.execute(b.build())
    }
    private companion object { val JSON = "application/json; charset=utf-8".toMediaType() }
}
internal data class MessageItem(val id: String, val channelId: String, val senderId: String, val text: String, val createAt: Long, val sendState: String, val clientMsgId: String? = null)
internal class MessagingException(val kind: String, message: String) : Exception(message)
internal fun displayText(raw: String): String = raw.filter { !it.isISOControl() || it == '\n' || it == '\t' }

// Thread-safe in-memory controller: newest-first snapshot, `before` pages merge, newest 500 kept.
internal class MessagingController(
    baseUrl: String, private val tokenProvider: () -> String?, private val transport: MessagingTransport = OkHttpMessagingTransport(),
    private val outbox: FfiOutboxTracker = FfiOutboxTracker(), private val selfUserId: String = "",
) {
    private val base = baseUrl.trimEnd('/'); private val lock = Any()
    private val channelInfo = lruMap<String, ChannelRecord>(MAX_TRACKED_CHANNELS); private val confirmed = lruMap<String, MutableMap<String, PostRecord>>(MAX_TRACKED_CHANNELS)
    private val pending = LinkedHashMap<String, MessageItem>(); private val cursors = lruMap<String, String?>(MAX_TRACKED_CHANNELS)
    private val morePages = lruMap<String, Boolean>(MAX_TRACKED_CHANNELS); private val teamUnread = lruMap<String, Long>(MAX_TRACKED_CHANNELS); private var lastError: String? = null
    fun listChannels(): List<ChannelRecord> {
        val res = transport.get("$base/api/v4/users/me/channels", token()); checkOk(res)
        val list = try { parseChannelList(res.body) } catch (_: FfiException) { throw MessagingException("malformed_response", "invalid channel list") }
        synchronized(lock) { list.forEach { channelInfo[it.id] = it }; lastError = null }; return list.toList()
    }
    fun snapshotChannels(): List<ChannelRecord> = synchronized(lock) { channelInfo.values.toList() }
    fun loadChannelPage(channelId: String, beforeId: String? = null, perPage: Int = 60): List<MessageItem> {
        val ch = canon(channelId); val before = beforeId?.let { canon(it) }; val tok = token()
        var size = perPage.coerceIn(1, 200).toLong()
        for (attempt in 0..4) {
            val knownBefore = synchronized(lock) { confirmed[ch]?.keys?.toSet().orEmpty() }
            val res = try { transport.get("$base/api/v4/channels/$ch/posts${postsPageQuery(before, null, size)}", tok) } catch (e: BodyTooLargeException) {
                size = shrinkOrThrow(size, attempt); continue
            } catch (_: IOException) { setError("network"); throw MessagingException("network", "load failed") }
            checkOk(res)
            val page = try { parsePostPage(res.body) } catch (e: FfiException) {
                if (e is FfiException.InputTooLarge) { size = shrinkOrThrow(size, attempt); continue }
                throw MessagingException("malformed_response", "invalid or oversized post page")
            }
            synchronized(lock) {
                val map = confirmed.getOrPut(ch) { HashMap() }
                if (before == null) { val fresh = page.order.toHashSet(); map.keys.retainAll { it !in knownBefore || it in fresh } }
                page.posts.forEach { mergePostLocked(ch, it) }
                map.values.minWithOrNull(compareBy<PostRecord> { it.createAt }.thenBy { it.id })?.let { cursors[ch] = it.id }
                morePages[ch] = page.order.size.toLong() >= size; lastError = null
            }
            return snapshotMessages(ch)
        }
        throw MessagingException("input_too_large", "page too large")
    }
    fun snapshotMessages(channelId: String): List<MessageItem> = synchronized(lock) {
        val ch = canon(channelId)
        (confirmed[ch]?.values.orEmpty().map { it.toItem() } + pending.values.filter { it.channelId == ch })
            .sortedWith(compareByDescending<MessageItem> { it.createAt }.thenBy { it.id }).take(MAX_CACHED_POSTS_PER_CHANNEL).toList()
    }
    fun oldestCursor(channelId: String): String? = synchronized(lock) { cursors[canon(channelId)] }
    fun hasMore(channelId: String): Boolean = synchronized(lock) { morePages[canon(channelId)] == true }; fun lastErrorKind(): String? = synchronized(lock) { lastError }
    fun unreadFor(teamId: String): Long = synchronized(lock) { teamUnread[canon(teamId)] ?: 0L }
    @Suppress("UNUSED_PARAMETER") fun markViewed(channelId: String, teamId: String = ""): Boolean {
        val ch = canon(channelId)
        val body = JSONObject().put("channel_id", ch).toString().toByteArray(Charsets.UTF_8)
        checkOk(transport.post("$base/api/v4/channels/members/me/view", token(), body))
        synchronized(lock) { lastError = null }; return true
    }
    fun fetchTeamUnread(teamId: String): TeamUnreadRecord {
        val tid = canon(teamId); val res = transport.get("$base/api/v4/users/me/teams/$tid/unread", token()); checkOk(res)
        val u = try { parseTeamUnread(res.body) } catch (_: FfiException) { throw MessagingException("malformed_response", "invalid unread") }
        synchronized(lock) { teamUnread[tid] = u.msgCount; lastError = null }; return u
    }
    fun sendMessage(channelId: String, text: String): String {
        val draft = try { buildPostDraft(channelId, text, "") } catch (_: FfiException) { throw MessagingException("invalid_input", "invalid message") }
        val key = validateClientMessageId(UUID.randomUUID().toString())
        val started = try { synchronized(lock) { outbox.beginSend(draft.channelId, draft.message, "", key).also { ok ->
            if (ok) pending[key] = MessageItem("pending:$key", draft.channelId, selfUserId, draft.message, System.currentTimeMillis(), "sending", key) } }
        } catch (_: FfiException) { throw MessagingException("outbox_full", "send queue full") }
        if (!started) return key
        doSend(key, draft.channelId, draft.message); return key
    }
    fun retryMessage(clientMsgId: String) {
        val item = synchronized(lock) {
            if (outbox.retryKey(clientMsgId) == null) throw MessagingException("invalid_input", "unknown send")
            pending[clientMsgId] ?: throw MessagingException("invalid_input", "unknown send")
        }
        doSend(clientMsgId, item.channelId, item.text)
    }
    fun editMessage(postId: String, newText: String): Boolean {
        val pid = canon(postId); if (newText.isBlank() || newText.length > MAX_MESSAGE_CHARS) throw MessagingException("invalid_input", "invalid message")
        val body = JSONObject().put("message", newText).toString().toByteArray(Charsets.UTF_8)
        val res = checkOk(transport.put("$base/api/v4/posts/$pid/patch", token(), body))
        val p = try { parsePost(res.body) } catch (_: FfiException) { throw MessagingException("malformed_response", "invalid post") }
        synchronized(lock) { mergePostLocked(p.channelId, p); lastError = null }; return true
    }
    fun deleteMessage(postId: String): Boolean {
        val pid = canon(postId); checkOk(transport.delete("$base/api/v4/posts/$pid", token()))
        synchronized(lock) { confirmed.values.forEach { it.remove(pid) }; lastError = null }; return true
    }
    fun applyIncomingPost(post: PostRecord) {
        val ch = canon(post.channelId); synchronized(lock) { mergePostLocked(ch, post) }
    }
    private fun doSend(key: String, channelId: String, message: String) {
        val body = JSONObject().put("channel_id", channelId).put("message", message).put("client_msg_id", key).toString().toByteArray(Charsets.UTF_8)
        synchronized(lock) { pending[key]?.let { pending[key] = it.copy(sendState = "sending") } }
        val res = try { transport.post("$base/api/v4/posts", token(), body) } catch (_: IOException) {
            markFailed(key, "network"); throw MessagingException("network", "send failed; retry available")
        }
        val hs = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat"))
        if (!hs.ok) {
            if (hs.retryable) { markFailed(key, hs.kind); throw MessagingException(hs.kind, "send failed; retry available") }
            synchronized(lock) { pending.remove(key); outbox.abandon(key); lastError = hs.kind }; throw MessagingException(hs.kind, "message rejected")
        }
        val p = try { parsePost(res.body) } catch (_: FfiException) { markFailed(key, "malformed_response"); throw MessagingException("malformed_response", "invalid send response") }
        synchronized(lock) { try { outbox.complete(key, p.id) } catch (_: FfiException) {}; pending.remove(key); mergePostLocked(channelId, p); lastError = null }
    }
    private fun markFailed(key: String, kind: String) = synchronized(lock) { outbox.markAmbiguous(key); pending[key]?.let { pending[key] = it.copy(sendState = "failed") }; lastError = kind }
    private fun mergePostLocked(ch: String, p: PostRecord) {
        val map = confirmed.getOrPut(ch) { HashMap() }; if (p.deleteAt > 0) map.remove(p.id) else { val old = map[p.id]; if (old == null || p.updateAt >= old.updateAt) map[p.id] = p }
        if (map.size > MAX_CACHED_POSTS_PER_CHANNEL) { map.keys.retainAll(map.values.sortedByDescending { it.createAt }.take(MAX_CACHED_POSTS_PER_CHANNEL).mapTo(HashSet()) { it.id }) }
    }
    private fun PostRecord.toItem() = MessageItem(id, channelId, userId, displayText(message), createAt, "sent", null)
    private fun token() = tokenProvider()?.takeIf { it.isNotBlank() } ?: throw MessagingException("unauthorized", "authentication required")
    private fun canon(id: String) = try { normalizeId(id) } catch (_: FfiException) { throw MessagingException("invalid_input", "invalid id") }
    private fun setError(kind: String) { synchronized(lock) { lastError = kind } }
    private fun shrinkOrThrow(size: Long, attempt: Int): Long {
        val next = if (attempt < 4) shrinkPerPageOnOversize(size) else null
        if (next != null) return next
        setError("input_too_large"); throw MessagingException("input_too_large", "page too large")
    }
    private fun checkOk(res: HttpResult): HttpResult {
        val hs = classifyHttpStatus(res.status.toLong(), res.header("Retry-After"), res.header("x-mm-compat"))
        if (!hs.ok) { setError(hs.kind); throw MessagingException(hs.kind, "request failed") }
        return res
    }
    private fun <K, V> lruMap(max: Int): LinkedHashMap<K, V> = object : LinkedHashMap<K, V>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<K, V>) = size > max
    }
    companion object { const val MAX_CACHED_POSTS_PER_CHANNEL = 500; const val MAX_TRACKED_CHANNELS = 200; const val MAX_MESSAGE_CHARS = 4000 }
}
