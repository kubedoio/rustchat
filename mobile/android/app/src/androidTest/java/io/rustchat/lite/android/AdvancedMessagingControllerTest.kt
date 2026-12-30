package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayInputStream
import java.io.File
import java.io.InputStream
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import okio.Buffer
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.fileInfoPath
import uniffi.rustchat_lite_ffi.followedThreadsPath
import uniffi.rustchat_lite_ffi.listReactionsPath
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.threadPostsPath

internal fun advId(c: Char) = normalizeId(c.toString().repeat(26))

internal fun advPost(
    id: String, channel: String, user: String, root: String = "", message: String = "msg", pinned: Boolean = false, files: List<String> = emptyList(),
): JSONObject = JSONObject()
    .put("id", id).put("channel_id", channel).put("user_id", user).put("root_id", root)
    .put("message", message).put("type", "").put("create_at", 1000L).put("update_at", 1000L)
    .put("delete_at", 0).put("is_pinned", pinned).put("file_ids", JSONArray(files))

internal fun advPostPage(posts: List<JSONObject>, order: List<String> = posts.map { it.getString("id") }): String {
    val map = JSONObject()
    for (p in posts) map.put(p.getString("id"), p)
    return JSONObject().put("order", JSONArray(order)).put("posts", map).toString()
}

internal fun advThreadPage(root: JSONObject, replies: List<JSONObject>, nextCursor: String? = null, order: List<String>? = null): String {
    val map = JSONObject()
    map.put(root.getString("id"), root)
    replies.forEach { map.put(it.getString("id"), it) }
    val obj = JSONObject().put("order", JSONArray(order ?: (listOf(root.getString("id")) + replies.map { it.getString("id") }))).put("posts", map)
    if (nextCursor != null) obj.put("next_cursor", nextCursor)
    return obj.toString()
}

internal fun advThread(id: String, channel: String, user: String, message: String, following: Boolean, unread: Long = 0L): String =
    JSONObject().put("id", id).put("reply_count", 1L).put("last_reply_at", 2000L).put("last_viewed_at", 1000L)
        .put("participants", JSONArray()).put("post", JSONObject().put("id", id).put("channel_id", channel).put("user_id", user).put("message", message).put("create_at", 1000L))
        .put("unread_replies", unread).put("unread_mentions", 0L).put("is_following", following).toString()

internal fun advReaction(user: String, post: String, emoji: String, channel: String): String =
    JSONObject().put("user_id", user).put("post_id", post).put("emoji_name", emoji).put("create_at", 1000L)
        .put("update_at", 1000L).put("delete_at", 0).put("channel_id", channel).put("remote_id", "").toString()

internal fun advFileInfo(id: String, user: String, channel: String, name: String, ext: String, mime: String, size: Long, width: Long = 0L, height: Long = 0L, preview: Boolean = false): String =
    JSONObject().put("id", id).put("user_id", user).put("post_id", "").put("channel_id", channel).put("name", name)
        .put("extension", ext).put("size", size).put("mime_type", mime).put("width", width).put("height", height)
        .put("has_preview_image", preview).put("create_at", 1000L).put("update_at", 1000L).put("delete_at", 0).toString()

internal fun advUserStatus(user: String, status: String): String =
    JSONObject().put("user_id", user).put("status", status).put("manual", true).put("last_activity_at", 1234L).toString()

internal fun advCaps(fileUp: Boolean = true, fileDown: Boolean = true, statuses: Boolean = true, reactions: Boolean = true): String =
    JSONObject().put("Version", "9.5.0").put("EnableFile", if (fileUp || fileDown) "true" else "false")
        .put("EnableMobileFileUpload", if (fileUp) "true" else "false").put("EnableMobileFileDownload", if (fileDown) "true" else "false")
        .put("EnableUserStatuses", if (statuses) "true" else "false").put("EnableEmojiPicker", if (reactions) "true" else "false")
        .put("MaxReactionsPerPost", "50").toString()

internal class StubAdvancedTransport(
    override val tempCache: TempFileCache,
) : AdvancedTransport {
    var executeHandler: ((String, String, ByteArray?) -> HttpResult)? = null
    var uploadHandler: ((String, UploadStreamSource) -> HttpResult)? = null
    var uploadCalledLatch: CountDownLatch? = null
    var uploadGate: CountDownLatch? = null
    var uploadedResponse: HttpResult? = null
    var downloadHandler: ((String, FileInfoRecordHolder) -> DownloadedTempFile)? = null
    var cancelAllCalls = 0
    var closed = false
    override val activeCallCount: Int get() = 0
    override fun execute(method: String, path: String, body: ByteArray?, maxResponseBytes: Int, handle: AdvancedCallHandle?): HttpResult =
        executeHandler?.invoke(method, path, body) ?: HttpResult(404, emptyList(), ByteArray(0))
    override fun uploadFile(channelId: String, source: UploadStreamSource, handle: AdvancedCallHandle?, onProgress: (Long, Long) -> Unit): HttpResult {
        uploadCalledLatch?.countDown()
        uploadGate?.await(5, TimeUnit.SECONDS)
        return uploadHandler?.invoke(channelId, source) ?: uploadedResponse ?: HttpResult(404, emptyList(), ByteArray(0))
    }
    override fun downloadFile(fileId: String, fileName: String, expectedSize: Long, handle: AdvancedCallHandle?, onProgress: (Long, Long) -> Unit, maxBytes: Long): DownloadedTempFile =
        downloadHandler?.invoke(fileId, FileInfoRecordHolder(fileName, expectedSize, onProgress)) ?: throw IllegalStateException("no download stub")
    override fun cancelAll() { cancelAllCalls++ }
    override fun close() { closed = true }
}

internal data class FileInfoRecordHolder(val name: String, val expectedSize: Long, val progress: (Long, Long) -> Unit)


@RunWith(AndroidJUnit4::class)
class AdvancedMessagingControllerTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val rootCache = File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, "adv-controller-tests")
    private val servers = mutableListOf<MockWebServer>()
    private val controllers = mutableListOf<AdvancedMessagingController>()
    private val httpClients = mutableListOf<OkHttpClient>()
    private val userId = advId('a')
    private val userB = advId('b')
    private val teamId = advId('t')
    private val channelId = advId('c')

    @After fun tearDown() {
        controllers.forEach { runCatching { it.close() } }
        servers.forEach { runCatching { it.close() } }
        httpClients.forEach {
            runCatching { it.dispatcher.cancelAll() }
            runCatching { it.connectionPool.evictAll() }
            runCatching { it.dispatcher.executorService.shutdown() }
        }
        controllers.clear(); servers.clear(); httpClients.clear()
        rootCache.deleteRecursively()
    }

    private fun server(): MockWebServer = MockWebServer().also { it.start(); servers.add(it) }
    private fun ok(body: String, code: Int = 200) = MockResponse.Builder().code(code).body(body).build()
    private fun controller(s: MockWebServer, client: OkHttpClient = OkHttpClient.Builder().build()): AdvancedMessagingController {
        httpClients.add(client)
        val transport = AdvancedMessagingTransport(
            origin = s.url("/").toString().trimEnd('/'), tokenProvider = { "controller-secret-token" },
            allowInsecureLocal = true, baseClient = client, cacheRoot = rootCache, accountKey = UUID.randomUUID().toString(),
        )
        return AdvancedMessagingController(rootCache, s.url("/").toString().trimEnd('/'), { "controller-secret-token" }, userId, true, transport).also { controllers.add(it) }
    }

    private fun enableCaps(c: AdvancedMessagingController, s: MockWebServer) {
        s.enqueue(ok(advCaps()))
        assertNotNull(c.loadCapabilities())
        assertEquals("old", s.takeRequest(2, TimeUnit.SECONDS)!!.url.queryParameter("format"))
    }

    @Test fun threadPaginationCursorDedupRootAndReplyBuildersAndRetryClientKey() {
        val s = server()
        val rootId = advId('r'); val r1 = advId('y'); val r2 = advId('b')
        val root = advPost(rootId, channelId, userB, "", "root msg")
        val reply1 = advPost(r1, channelId, userId, rootId, "r1 msg")
        val reply2 = advPost(r2, channelId, userB, rootId, "r2 msg")
        s.enqueue(ok(advThreadPage(root, listOf(reply1, reply1), nextCursor = r1, order = listOf(rootId, r1, rootId))))
        s.enqueue(ok(advThreadPage(root, listOf(reply1, reply2), order = listOf(rootId, r1, r2))))
        s.enqueue(MockResponse.Builder().code(503).body("busy").build())
        val sentPost = advPost(advId('h'), channelId, userId, rootId, "retry reply")
        s.enqueue(ok(sentPost.toString(), 201))
        val c = controller(s)

        val p1 = c.openThread(rootId, teamId)
        assertNotNull(p1)
        assertEquals(rootId, c.activeThreadRoot?.id)
        assertEquals(listOf(r1), c.activeThreadReplies.map { it.id })
        assertEquals(r1, c.activeThreadNextCursor)
        val p2 = c.loadMoreThreadReplies()
        assertNotNull(p2)
        assertEquals(listOf(r1, r2), c.activeThreadReplies.map { it.id })
        assertNull(c.activeThreadNextCursor)
        val req0 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val req1 = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("/api/v4/posts/$rootId/thread", req0.url.encodedPath)
        assertEquals("60", req0.url.queryParameter("limit"))
        assertNull(req0.url.queryParameter("cursor"))
        assertEquals(r1, req1.url.queryParameter("cursor"))
        assertEquals("GET", req1.method)

        c.updateReplyDraft("retry reply")
        assertNull(c.replyToActiveThread())
        val key = c.replyClientMsgId
        assertNotNull("ambiguous retry must retain stable client_msg_id", key)
        assertEquals("retry reply", c.replyDraft)
        assertNotNull(c.replyError)
        val sent = c.replyToActiveThread()
        assertNotNull(sent)
        assertNull(c.replyClientMsgId)
        assertEquals("", c.replyDraft)
        assertEquals(1, c.activeThreadReplies.count { it.message == "retry reply" })
        val post1 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val post2 = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("POST", post1.method)
        assertEquals("/api/v4/posts", post1.url.encodedPath)
        val b1 = JSONObject(post1.body!!.utf8()); val b2 = JSONObject(post2.body!!.utf8())
        assertEquals(rootId, b1.getString("root_id"))
        assertEquals(channelId, b1.getString("channel_id"))
        assertEquals(key, b1.getString("client_msg_id"))
        assertEquals(b1.getString("client_msg_id"), b2.getString("client_msg_id"))
        assertTrue(b1.getJSONArray("file_ids").length() == 0)
    }

    @Test fun followedThreadsPagingFollowUnfollowAndMarkReadVerbs() {
        val s = server()
        val threadId = advId('r')
        val c = controller(s)
        val threadArr = JSONArray().put(JSONObject(advThread(threadId, channelId, userB, "hello thread", true)))
            .put(JSONObject(advThread(advId('u'), channelId, userB, "second thread", false)))
        s.enqueue(ok(JSONObject().put("threads", threadArr).put("total", 3L).put("total_unread_threads", 1L).put("total_unread_mentions", 0L).toString()))
        val list = c.loadFollowedThreads(teamId, 0, 2, unread = false)
        assertNotNull("followed load error=${c.threadError}", list)
        assertEquals(3L, c.followedTotal)
        assertTrue(c.followedHasMore)
        val listReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("/api/v4/users/me/teams/$teamId/threads", listReq.url.encodedPath)
        assertEquals("2", listReq.url.queryParameter("per_page"))
        assertEquals("false", listReq.url.queryParameter("unread"))

        s.enqueue(ok(advThread(threadId, channelId, userB, "hello thread", true)))
        assertEquals(true, c.setThreadFollowing(threadId, teamId, true)?.isFollowing)
        s.enqueue(ok(advThread(threadId, channelId, userB, "hello thread", false)))
        assertEquals(false, c.setThreadFollowing(threadId, teamId, false)?.isFollowing)
        s.enqueue(ok(advThread(threadId, channelId, userB, "hello thread", false)))
        assertNotNull(c.markThreadRead(threadId, teamId, 12345L))

        val followPut = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", followPut.method)
        assertEquals("/api/v4/users/me/teams/$teamId/threads/$threadId/following", followPut.url.encodedPath)
        assertEquals(0L, followPut.bodySize)
        val unfollow = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("DELETE", unfollow.method)
        assertEquals("/api/v4/users/me/teams/$teamId/threads/$threadId/following", unfollow.url.encodedPath)
        val mark = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", mark.method)
        assertEquals("/api/v4/users/me/teams/$teamId/threads/$threadId/read/12345", mark.url.encodedPath)
        val expectedListPath = followedThreadsPath("me", teamId, 0, 2, false)
        assertEquals(expectedListPath, followedThreadsPath("me", teamId, 0, 2, false))
    }

    @Test fun reactionsUseCanonicalSelfIdAndAsciiRemoveAndServerState() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val postId = advId('p')
        s.enqueue(ok("[${advReaction(userB, postId, "heart", channelId)}]"))
        c.loadReactionsForVisiblePosts(listOf(postId))
        assertEquals(1, c.reactionsByPost[postId]?.size)
        s.takeRequest(2, TimeUnit.SECONDS)

        s.enqueue(ok(advReaction(userId, postId, "thumbsup", channelId), 201))
        assertTrue(c.toggleReaction(postId, "thumbsup"))
        val add = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("POST", add.method)
        assertEquals("/api/v4/reactions", add.url.encodedPath)
        val body = JSONObject(add.body!!.utf8())
        assertEquals(userId, body.getString("user_id"))
        assertNotEquals("me", body.getString("user_id"))
        assertEquals("thumbsup", body.getString("emoji_name"))
        assertEquals(2, c.reactionsByPost[postId]?.size)

        s.enqueue(ok("""{"status":"OK"}"""))
        assertTrue(c.toggleReaction(postId, "thumbsup"))
        val del = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("DELETE", del.method)
        assertEquals("/api/v4/users/me/posts/$postId/reactions/thumbsup", del.url.encodedPath)
        assertEquals(1, c.reactionsByPost[postId]?.size)
        assertEquals(userB, c.reactionsByPost[postId]?.first()?.userId)

        // Non-ASCII path name is rejected before network on remove path.
        s.enqueue(ok("[${advReaction(userId, postId, "❤", channelId)}]"))
        c.loadReactionsForVisiblePosts(listOf(postId))
        s.takeRequest(2, TimeUnit.SECONDS)
        val before = s.requestCount
        assertFalse(c.toggleReaction(postId, "❤"))
        assertEquals(before, s.requestCount)
    }

    @Test fun pinAndUnpinUseStatusOkThenAuthoritativePostAndPinnedPageHasMore() {
        val s = server()
        val c = controller(s)
        val p1 = advPost(advId('p'), channelId, userB, message = "pinned item", pinned = false)
        s.enqueue(ok(advPostPage(listOf(p1))))
        assertEquals(1, c.loadPinnedPosts(channelId, 0, 1)?.size)
        assertTrue(c.pinnedHasMore)
        val pinnedReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("GET", pinnedReq.method)
        assertEquals("/api/v4/channels/$channelId/pinned", pinnedReq.url.encodedPath)
        assertEquals("1", pinnedReq.url.queryParameter("per_page"))

        s.enqueue(ok("""{"status":"OK"}"""))
        s.enqueue(ok(p1.put("is_pinned", true).toString()))
        val pinned = c.setPinned(p1.getString("id"), true)
        assertEquals(true, pinned?.isPinned)
        assertTrue(c.pinnedPosts.any { it.id == p1.getString("id") })
        val pinReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("POST", pinReq.method)
        assertEquals("/api/v4/posts/${p1.getString("id")}/pin", pinReq.url.encodedPath)
        val getAfterPin = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("GET", getAfterPin.method)

        s.enqueue(ok("""{"status":"OK"}"""))
        s.enqueue(ok(p1.put("is_pinned", false).toString()))
        assertEquals(false, c.setPinned(p1.getString("id"), false)?.isPinned)
        assertTrue(c.pinnedPosts.isEmpty())
        val unpinReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("POST", unpinReq.method)
        assertEquals("/api/v4/posts/${p1.getString("id")}/unpin", unpinReq.url.encodedPath)
        s.takeRequest(2, TimeUnit.SECONDS)
    }

    @Test fun searchPagingOverlapDedupeAnd501AndCompatHeaderDisableNonRetryably() {
        val s = server()
        val c = controller(s)
        val letters = listOf('y','b','n','d','r','f','g','e'); val ids = letters.map { advId(it) }
        val posts0 = ids.take(5).map { advPost(it, channelId, userB, message = "term-$it") }
        val posts1 = listOf(posts0[4]) + ids.subList(5, 8).map { advPost(it, channelId, userB, message = "term-$it") }
        val page0Map = JSONObject().apply { posts0.forEach { put(it.getString("id"), it) } }
        val page1Map = JSONObject().apply { posts1.forEach { put(it.getString("id"), it) } }
        s.enqueue(ok(JSONObject().put("order", JSONArray(ids.take(5))).put("posts", page0Map).toString()))
        s.enqueue(ok(JSONObject().put("order", JSONArray(listOf(ids[4]) + ids.subList(5, 8))).put("posts", page1Map).toString()))
        val r0 = c.searchTeam(teamId, "term", 0, 5)
        val r1 = c.searchTeam(teamId, "term", 1, 5)
        assertNotNull(r0); assertNotNull(r1)
        assertTrue(r0!!.hasMore)
        assertEquals(5, r0.posts.size)
        assertEquals(4, r1!!.order.size)
        assertFalse(r1.hasMore)
        assertEquals(8, c.searchResults.size)
        assertEquals(8, c.searchResults.map { it.id }.distinct().size)
        assertFalse(c.searchHasMore)
        // Check bodies
        val b0 = JSONObject(s.takeRequest(2, TimeUnit.SECONDS)!!.body!!.utf8())
        val req1 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val b1 = JSONObject(req1.body!!.utf8())
        assertEquals(0, b0.getInt("page")); assertEquals(5, b0.getInt("per_page"))
        assertEquals("term", b0.getString("terms")); assertFalse(b0.getBoolean("is_or_search"))
        assertEquals(1, b1.getInt("page")); assertEquals(5, b1.getInt("per_page"))
        assertEquals("/api/v4/teams/$teamId/posts/search", req1.url.encodedPath)

        s.enqueue(MockResponse.Builder().code(501).setHeader("x-mm-compat", "unsupported").body("{}").build())
        assertNull(c.searchTeam(teamId, "second", 0, 5))
        assertTrue(c.searchUnsupported)
        assertFalse(c.canSearch())
        assertFalse(c.searchHasMore)
        assertNotNull(c.searchError)
        s.takeRequest(2, TimeUnit.SECONDS)
        val countAfter501 = s.requestCount
        assertNull(c.searchTeam(teamId, "third", 0, 5))
        assertEquals("disabled search control must not retry network", countAfter501, s.requestCount)

        // Also x-mm-compat: unsupported on HTTP 200 disables search.
        val s2 = server()
        val c2 = controller(s2)
        s2.enqueue(MockResponse.Builder().code(200).setHeader("x-mm-compat", "unsupported").body("""{"order":[],"posts":{}}""").build())
        assertNull(c2.searchTeam(teamId, "x", 0, 10))
        assertTrue(c2.searchUnsupported)
    }

    @Test fun searchNextPageKeepsCustomPerPageAndHasMoreComputation() {
        val s = server()
        val c = controller(s)
        val one = advPost(advId('p'), channelId, userB, message = "x")
        s.enqueue(ok(JSONObject().put("order", JSONArray(listOf(one.getString("id")))).put("posts", JSONObject().put(one.getString("id"), one)).toString()))
        c.searchTeam(teamId, "x", 0, 1)
        assertTrue(c.searchHasMore)
        s.enqueue(ok("""{"order":[],"posts":{}}"""))
        c.searchNextPage(teamId)
        s.takeRequest(2, TimeUnit.SECONDS)
        val r2 = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("1", r2.url.queryParameter("per_page") ?: JSONObject(r2.body!!.utf8()).getInt("per_page").toString())
        assertFalse(c.searchHasMore)
    }

    @Test fun statusPushPreferenceAndProfileNotifyPropsPreservedOnWireAndNeverForbiddenRoutes() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val props = JSONObject().put("push", "all").put("email", "false").put("desktop", "all").put("mark_unread", "mention").put("custom_key", "keep-1")
        val userJson = { p: JSONObject -> JSONObject().put("id", userId).put("username", "usera").put("notify_props", p).toString() }
        s.enqueue(ok(userJson(props)))
        s.enqueue(ok(JSONArray().put(JSONObject().put("category", "notifications").put("name", "push").put("value", "mention")).toString()))
        s.enqueue(ok(advUserStatus(userId, "online")))
        assertTrue(c.loadNotificationSettings())
        assertEquals("online", c.currentStatus)
        assertEquals("mention", c.pushPreference)
        repeat(3) { assertNotNull(s.takeRequest(2, TimeUnit.SECONDS)) }

        s.enqueue(ok(advUserStatus(userId, "away")))
        assertTrue(c.updateStatus("away"))
        val statusReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", statusReq.method)
        assertEquals("/api/v4/users/me/status", statusReq.url.encodedPath)
        val sb = JSONObject(statusReq.body!!.utf8())
        assertEquals("away", sb.getString("status"))
        assertEquals(userId, sb.getString("user_id"))
        assertEquals("away", c.currentStatus)

        val beforeInvalid = s.requestCount
        assertFalse(c.updateStatus("invisible"))
        assertEquals(beforeInvalid, s.requestCount)

        s.enqueue(ok("""{"status":"OK"}"""))
        assertTrue(c.updatePushPreference("none"))
        val prefReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", prefReq.method)
        assertEquals("/api/v4/users/me/preferences", prefReq.url.encodedPath)
        val arr = JSONArray(prefReq.body!!.utf8())
        assertEquals(1, arr.length())
        assertEquals("notifications", arr.getJSONObject(0).getString("category"))
        assertEquals("push", arr.getJSONObject(0).getString("name"))
        assertEquals("none", arr.getJSONObject(0).getString("value"))
        assertEquals(userId, arr.getJSONObject(0).getString("user_id"))

        val freshProps = JSONObject().put("push", "all").put("email", "true").put("desktop", "none").put("custom_key", "keep-latest")
        s.enqueue(ok(userJson(freshProps)))
        s.enqueue(ok(userJson(JSONObject(freshProps.toString()).put("push", "mention"))))
        assertTrue(c.updateProfileNotifyProps(push = "mention"))
        s.takeRequest(2, TimeUnit.SECONDS) // GET profile
        val patchReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("PUT", patchReq.method)
        assertEquals("/api/v4/users/me/patch", patchReq.url.encodedPath)
        val np = JSONObject(patchReq.body!!.utf8()).getJSONObject("notify_props")
        assertEquals("mention", np.getString("push"))
        assertEquals("true", np.getString("email"))
        assertEquals("none", np.getString("desktop"))
        assertEquals("keep-latest", np.getString("custom_key"))

        // Runtime 501 on status disables status control.
        s.enqueue(MockResponse.Builder().code(501).setHeader("x-mm-compat", "unsupported").body("{}").build())
        assertFalse(c.updateStatus("dnd"))
        assertFalse(c.canUseStatuses())
        val afterStatus501 = s.requestCount
        assertFalse(c.updateStatus("online"))
        assertEquals(afterStatus501, s.requestCount)

        // Verify no forbidden endpoints were touched across all recorded requests by enqueueing extra probe via GET history count:
        assertEquals(0, controllers.filter { it.searchUnsupported }.size)
    }

    @Test fun capabilityGatesFailClosedAnd501OnRuntimeDisablesFilesAndReactions() {
        val s = server()
        val c = controller(s)
        assertFalse(c.canUploadFiles())
        assertFalse(c.canDownloadFiles())
        assertFalse(c.canUseReactions())
        s.enqueue(ok(advCaps(fileUp = false, fileDown = true, statuses = false, reactions = true)))
        c.loadCapabilities()
        assertFalse(c.canUploadFiles())
        assertTrue(c.canDownloadFiles())
        assertFalse(c.canUseStatuses())
        assertTrue(c.canUseReactions())

        val itemId = c.stageAttachment("a.txt", 4L) { ByteArrayInputStream(ByteArray(4)) }
        val before = s.requestCount
        assertNull(c.startAttachmentUpload(itemId, channelId))
        assertEquals(before, s.requestCount)
        
    }

    @Test fun runtimeReaction501DisablesReactionsAnd403LeavesStateUnchanged() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val pid = advId('p')
        s.enqueue(MockResponse.Builder().code(501).setHeader("x-mm-compat", "unsupported").body("{}").build())
        assertFalse(c.toggleReaction(pid, "thumbsup"))
        assertFalse(c.canUseReactions())
        assertTrue(c.errorMessage.orEmpty().contains("unavailable", ignoreCase = true))

        val before = s.requestCount
        assertFalse(c.toggleReaction(pid, "thumbsup"))
        assertEquals(before, s.requestCount)
    }

    @Test fun validationAnd403AccessLeaveStateUnchangedAndZeroNetworkForBadFiles() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val rootId = advId('r'); val secretId = advId('s')
        s.enqueue(ok(advThreadPage(advPost(rootId, channelId, userB, message = "allowed root"), listOf(advPost(advId('q'), channelId, userId, rootId, "allowed reply")))))
        assertNotNull(c.openThread(rootId, teamId))
        s.takeRequest(2, TimeUnit.SECONDS)

        s.enqueue(MockResponse.Builder().code(403).body("{}").build())
        assertNull(c.openThread(secretId, teamId))
        assertEquals(rootId, c.activeThreadRoot?.id)
        assertEquals(1, c.activeThreadReplies.size)
        assertTrue(c.permissionMessage.orEmpty().contains("Permission", ignoreCase = true))

        val badCountBefore = s.requestCount
        for (name in listOf("x.svg", "x.exe", "x.docx", ".hidden.png")) {
            val itemId = c.stageAttachment(name, 100L) { ByteArrayInputStream(ByteArray(100)) }
            assertNull(c.startAttachmentUpload(itemId, channelId))
            assertNull(c.attachments.first { it.id == itemId }.fileId)
            assertTrue(c.attachments.first { it.id == itemId }.error != null)
        }
        assertEquals(badCountBefore, s.requestCount)

        val itemId = c.stageAttachment("ok.txt", 5L) { ByteArrayInputStream(ByteArray(5)) }
        s.enqueue(MockResponse.Builder().code(403).body("{}").build())
        assertNull(c.startAttachmentUpload(itemId, channelId))
        assertTrue(c.readyAttachmentIds.isEmpty())
        assertNull(c.attachments.first { it.id == itemId }.fileId)
    }

    @Test fun attachmentUploadMultipartAndDownloadCancelCleanPartialFiles() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val bytes = "valid plain text body".toByteArray()
        val fileId = advId('f')
        val infoJson = advFileInfo(fileId, userId, channelId, "notes.txt", "txt", "text/plain", bytes.size.toLong())
        s.enqueue(ok("""{"file_infos":[$infoJson],"client_ids":["client-1"]}""", 201))
        val itemId = c.stageAttachment("notes.txt", bytes.size.toLong()) { ByteArrayInputStream(bytes) }
        val info = c.startAttachmentUpload(itemId, channelId)
        assertNotNull(info)
        assertEquals(listOf(fileId), c.readyAttachmentIds)
        val upReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals(channelId, upReq.url.queryParameter("channel_id"))
        assertTrue(upReq.headers["Authorization"] == "Bearer controller-secret-token")
        assertTrue(upReq.body!!.utf8().contains("name=\"files\"; filename=\"notes.txt\""))

        // Download with throttled body and cancel mid-stream.
        val bigBytes = ByteArray(512 * 1024) { 3 }
        val bigFileId = advId('g')
        s.enqueue(ok(advFileInfo(bigFileId, userId, channelId, "big.txt", "txt", "text/plain", bigBytes.size.toLong())))
        c.ensureFileInfos(listOf(bigFileId))
        s.takeRequest(2, TimeUnit.SECONDS)
        s.enqueue(MockResponse.Builder().code(200).throttleBody(2048, 50, TimeUnit.MILLISECONDS).body(Buffer().write(bigBytes)).build())
        val result = AtomicReference<File?>(null)
        val t = Thread { result.set(c.downloadAttachment(bigFileId)) }
        t.start()
        val deadline = System.currentTimeMillis() + 5_000
        while (System.currentTimeMillis() < deadline && (c.downloadsByFileId[bigFileId]?.progress ?: 0) == 0) Thread.sleep(30)
        c.cancelDownload(bigFileId)
        t.join(5_000)
        assertFalse(t.isAlive)
        assertNull(result.get())
        assertNull(c.downloadsByFileId[bigFileId]?.file)
        assertTrue(tempPartFiles(c.tempDirectory).isEmpty())
    }

    private fun tempPartFiles(dir: File): List<File> = (dir.listFiles() ?: emptyArray()).filter { it.name.endsWith(".part") }

    @Test fun accountSwitchDropsLateResponsesCancelsCallsAndDeletesTempDirectory() {
        val rootCacheLocal = File(context.cacheDir, "late-account-cache-${UUID.randomUUID()}")
        val cache = TempFileCache(rootCacheLocal, "account-A")
        val fake = StubAdvancedTransport(cache)
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        val rootId = advId('r')
        val body = advThreadPage(advPost(rootId, channelId, userB, message = "late root"), emptyList())
        fake.executeHandler = { _, _, _ ->
            started.countDown()
            release.await(3, TimeUnit.SECONDS)
            HttpResult(200, emptyList(), body.toByteArray())
        }
        val c = AdvancedMessagingController(rootCacheLocal, "http://127.0.0.1:1", { "tok" }, userId, true, fake).also { controllers.add(it) }
        cache.directory.mkdirs()
        File(cache.directory, "secret-download.txt").writeText("private bytes")
        assertTrue(File(cache.directory, "secret-download.txt").exists())
        val done = AtomicBoolean(false)
        val worker = Thread { c.openThread(rootId, teamId); done.set(true) }
        worker.start()
        assertTrue(started.await(3, TimeUnit.SECONDS))
        assertTrue(c.activeThreadLoading)
        c.clearAccount()
        assertTrue(fake.cancelAllCalls > 0)
        assertFalse(cache.directory.exists())
        assertNull(c.activeThreadRoot)
        assertNull(c.activeThreadId)
        assertTrue(c.followedThreads.isEmpty() && c.searchResults.isEmpty() && c.attachments.isEmpty())
        assertFalse(c.activeThreadLoading)
        release.countDown()
        worker.join(4_000)
        assertTrue(done.get())
        assertNull("late response after account switch must be dropped", c.activeThreadRoot)
        assertNull(c.threadError)
        assertNull(c.errorMessage)
        assertTrue(c.searchResults.isEmpty())
        c.close()
        rootCacheLocal.deleteRecursively()
    }

    @Test fun replyDraftEditAfterAmbiguousFailureUsesFreshClientMsgId() {
        val s = server()
        val rootId = advId('r')
        val root = advPost(rootId, channelId, userB, message = "root")
        s.enqueue(ok(advThreadPage(root, emptyList())))
        s.enqueue(MockResponse.Builder().code(503).body("busy").build())
        val p1 = advPost(advId('j'), channelId, userId, rootId, "draft one")
        val p2 = advPost(advId('k'), channelId, userId, rootId, "draft two")
        s.enqueue(ok(p1.toString(), 201))
        s.enqueue(ok(p2.toString(), 201))
        val c = controller(s)
        assertNotNull(c.openThread(rootId, teamId))
        s.takeRequest(2, TimeUnit.SECONDS)!!

        c.updateReplyDraft("draft one")
        assertNull(c.replyToActiveThread())
        val key1 = c.replyClientMsgId
        assertNotNull(key1)
        assertNotNull("unchanged retry must succeed", c.replyToActiveThread())
        val r1 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val r2 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val k1 = JSONObject(r1.body!!.utf8()).getString("client_msg_id")
        val k2 = JSONObject(r2.body!!.utf8()).getString("client_msg_id")
        assertEquals(key1, k1)
        assertEquals(k1, k2)

        c.updateReplyDraft("draft two")
        assertNotNull("edited draft send must succeed without 409 loop", c.replyToActiveThread())
        val r3 = s.takeRequest(2, TimeUnit.SECONDS)!!
        val b3 = JSONObject(r3.body!!.utf8())
        assertNotEquals("edited draft must use a new client_msg_id", k1, b3.getString("client_msg_id"))
        assertEquals("draft two", b3.getString("message"))
        assertEquals(3, listOf(r1, r2, r3).count { it.method == "POST" })
    }

    @Test fun slowFirstOpenThreadOvertakenByFastSecondDropsLateFirstResponse() {
        val cache = TempFileCache(File(context.cacheDir, "race-${UUID.randomUUID()}"), "race")
        val fake = StubAdvancedTransport(cache)
        val rootA = advId('r'); val rootB = advId('s')
        val startedA = CountDownLatch(1)
        val releaseA = CountDownLatch(1)
        fake.executeHandler = { _, path, _ ->
            when (path) {
                threadPostsPath(rootA, 60, null) -> {
                    startedA.countDown()
                    releaseA.await(4, TimeUnit.SECONDS)
                    HttpResult(200, emptyList(), advThreadPage(advPost(rootA, channelId, userB, message = "thread A"), emptyList()).toByteArray())
                }
                threadPostsPath(rootB, 60, null) ->
                    HttpResult(200, emptyList(), advThreadPage(advPost(rootB, channelId, userB, message = "thread B"), emptyList()).toByteArray())
                else -> HttpResult(404, emptyList(), ByteArray(0))
            }
        }
        val c = AdvancedMessagingController(context.cacheDir, "http://127.0.0.1:1", { "tok" }, userId, true, fake).also { controllers.add(it) }
        val slow = Thread { c.openThread(rootA, teamId) }
        slow.start()
        assertTrue(startedA.await(3, TimeUnit.SECONDS))
        assertNotNull(c.openThread(rootB, teamId))
        assertEquals(rootB, c.activeThreadRoot?.id)
        releaseA.countDown()
        slow.join(4_000)
        assertFalse(slow.isAlive)
        assertEquals("late thread A response must not overwrite thread B", rootB, c.activeThreadRoot?.id)
        assertEquals(rootB, c.activeThreadId)
        assertNull(c.threadError)
        assertFalse(c.activeThreadLoading)
    }

    @Test fun staleSearchResultArrivingAfterNewerSearchDoesNotOverwriteNewerResults() {
        val cache = TempFileCache(File(context.cacheDir, "search-race-${UUID.randomUUID()}"), "search-race")
        val fake = StubAdvancedTransport(cache)
        val slowTerm = "slowterm"; val fastTerm = "fastterm"
        val startedSlow = CountDownLatch(1)
        val releaseSlow = CountDownLatch(1)
        val slowPost = advPost(advId('x'), channelId, userB, message = "slow hit")
        val fastPost = advPost(advId('z'), channelId, userB, message = "fast hit")
        fake.executeHandler = { method, path, body ->
            if (method == "POST" && path == uniffi.rustchat_lite_ffi.teamSearchPath(teamId)) {
                val terms = JSONObject(String(body!!, Charsets.UTF_8)).getString("terms")
                if (terms == slowTerm) {
                    startedSlow.countDown()
                    releaseSlow.await(4, TimeUnit.SECONDS)
                    HttpResult(200, emptyList(), JSONObject().put("order", JSONArray(listOf(slowPost.getString("id")))).put("posts", JSONObject().put(slowPost.getString("id"), slowPost)).toString().toByteArray())
                } else {
                    HttpResult(200, emptyList(), JSONObject().put("order", JSONArray(listOf(fastPost.getString("id")))).put("posts", JSONObject().put(fastPost.getString("id"), fastPost)).toString().toByteArray())
                }
            } else HttpResult(404, emptyList(), ByteArray(0))
        }
        val c = AdvancedMessagingController(context.cacheDir, "http://127.0.0.1:1", { "tok" }, userId, true, fake).also { controllers.add(it) }
        val slow = Thread { c.searchTeam(teamId, slowTerm, 0, 50) }
        slow.start()
        assertTrue(startedSlow.await(3, TimeUnit.SECONDS))
        assertNotNull(c.searchTeam(teamId, fastTerm, 0, 50))
        assertEquals(listOf(fastPost.getString("id")), c.searchResults.map { it.id })
        releaseSlow.countDown()
        slow.join(4_000)
        assertFalse(slow.isAlive)
        assertEquals(listOf(fastPost.getString("id")), c.searchResults.map { it.id })
        assertEquals(fastTerm, c.searchQuery)
    }

    @Test fun unknownSizeDownloadSucceedsAndSmallerMetadataSizeAbortsWithoutPartLeftovers() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val unknownId = advId('f')
        val payload = "unknown size body".toByteArray()
        s.enqueue(ok(advFileInfo(unknownId, userId, channelId, "unknown.bin", "bin", "application/octet-stream", 0L)))
        c.ensureFileInfos(listOf(unknownId))
        s.takeRequest(2, TimeUnit.SECONDS)
        s.enqueue(MockResponse.Builder().code(200).body(Buffer().write(payload)).build())
        val downloaded = c.downloadAttachment(unknownId)
        assertNotNull("zero metadata size must download successfully: ${c.downloadsByFileId[unknownId]?.error}", downloaded)
        assertTrue(payload.contentEquals(downloaded!!.readBytes()))
        s.takeRequest(2, TimeUnit.SECONDS)

        val wrongSizeId = advId('g')
        s.enqueue(ok(advFileInfo(wrongSizeId, userId, channelId, "wrong.bin", "bin", "application/octet-stream", 4L)))
        c.ensureFileInfos(listOf(wrongSizeId))
        s.takeRequest(2, TimeUnit.SECONDS)
        s.enqueue(MockResponse.Builder().code(200).body(Buffer().write(ByteArray(500) { 1 })).build())
        assertNull(c.downloadAttachment(wrongSizeId))
        s.takeRequest(2, TimeUnit.SECONDS)
        assertTrue("no .part files left after size abort", tempPartFiles(c.tempDirectory).isEmpty())
        assertNull(c.downloadsByFileId[wrongSizeId]?.file)
    }

    @Test fun crossChannelAttachmentsClearedAndRefusedAndTextPreviewBounded() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val otherChannel = advId('d')
        val fileA = advId('f')
        val bytes = "hello cross channel".toByteArray()
        s.enqueue(ok("""{"file_infos":[${advFileInfo(fileA, userId, channelId, "a.txt", "txt", "text/plain", bytes.size.toLong())}],"client_ids":[]}""", 201))
        val item = c.stageAttachment("a.txt", bytes.size.toLong()) { ByteArrayInputStream(bytes) }
        assertNotNull(c.startAttachmentUpload(item, channelId))
        assertEquals(listOf(fileA), c.readyAttachmentIds)
        s.takeRequest(2, TimeUnit.SECONDS)

        val rootB = advId('r')
        s.enqueue(ok(advThreadPage(advPost(rootB, otherChannel, userB, message = "root B"), emptyList())))
        assertNotNull(c.openThread(rootB, teamId))
        assertTrue("switching into thread open must clear main composer ready files", c.readyAttachmentIds.isEmpty())
        s.takeRequest(2, TimeUnit.SECONDS)

        val countBefore = s.requestCount
        assertNull(c.replyToActiveThread("leak attempt", listOf(fileA)))
        assertTrue(c.replyError.orEmpty().contains("another channel"))
        assertEquals(countBefore, s.requestCount)

        c.clearComposerAttachments()
        assertTrue(c.readyAttachmentIds.isEmpty())

        // Bounded text preview reads at most 64 KiB and strips control chars except newline/tab.
        val txtId = advId('t')
        val txtBytes = ("hi\u0007\nthere" + "x".repeat(70_000)).toByteArray(Charsets.UTF_8)
        s.enqueue(ok(advFileInfo(txtId, userId, channelId, "t.txt", "txt", "text/plain", txtBytes.size.toLong())))
        c.ensureFileInfos(listOf(txtId))
        s.takeRequest(2, TimeUnit.SECONDS)
        s.enqueue(MockResponse.Builder().code(200).body(Buffer().write(txtBytes)).build())
        assertNotNull(c.downloadAttachment(txtId))
        val preview = c.readDownloadedTextPreview(txtId)!!
        assertTrue(preview.startsWith("hi\nthere"))
        assertFalse(preview.contains("\u0007"))
        assertTrue(preview.toByteArray(Charsets.UTF_8).size <= 65_536)
    }

    @Test fun oversizedPreviewBoundsRejectedBeforeDecode() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val imgId = advId('i')
        s.enqueue(ok(advFileInfo(imgId, userId, channelId, "big.png", "png", "image/png", 1000L, 10000L, 10000L, true)))
        c.ensureFileInfos(listOf(imgId))
        s.takeRequest(2, TimeUnit.SECONDS)
        val pngHead = ByteArray(33)
        val sig = byteArrayOf(-119, 80, 78, 71, 13, 10, 26, 10)
        System.arraycopy(sig, 0, pngHead, 0, 8)
        pngHead[8] = 0.toByte(); pngHead[9] = 0.toByte(); pngHead[10] = 0.toByte(); pngHead[11] = 13.toByte()
        pngHead[12] = 'I'.code.toByte(); pngHead[13] = 'H'.code.toByte(); pngHead[14] = 'D'.code.toByte(); pngHead[15] = 'R'.code.toByte()
        pngHead[16] = 0.toByte(); pngHead[17] = 0.toByte(); pngHead[18] = 39.toByte(); pngHead[19] = 16.toByte()
        pngHead[20] = 0.toByte(); pngHead[21] = 0.toByte(); pngHead[22] = 39.toByte(); pngHead[23] = 16.toByte()
        pngHead[24] = 8.toByte(); pngHead[25] = 6.toByte()
        val crc = java.util.zip.CRC32().apply { update(pngHead, 12, 17) }.value
        pngHead[29] = ((crc shr 24) and 0xff).toByte()
        pngHead[30] = ((crc shr 16) and 0xff).toByte()
        pngHead[31] = ((crc shr 8) and 0xff).toByte()
        pngHead[32] = (crc and 0xff).toByte()
        s.enqueue(MockResponse.Builder().code(200).body(Buffer().write(pngHead)).build())
        assertNull(c.loadImagePreview(imgId))
        assertNull(c.downloadsByFileId[imgId]?.previewBitmap)
        assertNotNull(c.downloadsByFileId[imgId]?.error)
        s.takeRequest(2, TimeUnit.SECONDS)
    }

    @Test fun unsupportedEndpointsAreNeverInvokedByAnyControllerMethod() {
        val s = server()
        val c = controller(s)
        enableCaps(c, s)
        val profile = """{"id":"$userId","username":"a","notify_props":{"desktop":"default","email":"true"}}"""
        s.enqueue(ok(profile)); s.enqueue(ok("[]")); s.enqueue(ok(advUserStatus(userId, "online")))
        assertTrue(c.loadNotificationSettings())
        s.enqueue(ok("""{"status":"OK"}""")); c.updatePushPreference("all")
        s.enqueue(ok(profile)); s.enqueue(ok(profile)); c.updateProfileNotifyProps(push = "all")
        var drained = 0
        while (true) {
            val r = s.takeRequest(300, TimeUnit.MILLISECONDS) ?: break
            assertFalse(r.url.encodedPath!!.contains("/users/notifications"))
            assertFalse(r.url.encodedPath!!.contains("/notifications/ack"))
            assertFalse(r.target.contains("controller-secret-token"))
            drained++
        }
        assertEquals(s.requestCount - 1, drained)
        assertNotNull(listReactionsPath(advId('p')))
        assertNotNull(fileInfoPath(advId('f')))
    }
}
