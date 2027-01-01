package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import java.net.SocketTimeoutException
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*

@RunWith(AndroidJUnit4::class)
class MessagingControllerTest {
    private fun id() = normalizeId(UUID.randomUUID().toString()); private val ch = id(); private val team = id(); private val user = id()

    private class FakeTransport : MessagingTransport {
        var getFn: (String) -> HttpResult = { HttpResult(200, emptyList(), "{}".toByteArray()) }
        var postFn: (String, ByteArray) -> HttpResult = { _, _ -> error("unexpected post") }
        var putResult: HttpResult = HttpResult(200, emptyList(), ByteArray(0))
        val gets = mutableListOf<String>(); val posts = mutableListOf<Pair<String, JSONObject>>(); var deleted: String? = null
        override fun get(url: String, token: String?): HttpResult { gets.add(url); return getFn(url) }
        override fun post(url: String, token: String?, body: ByteArray): HttpResult { if (!url.endsWith("/users/ids")) posts.add(url to JSONObject(String(body))); return postFn(url, body) }
        override fun put(url: String, token: String?, body: ByteArray) = putResult
        override fun delete(url: String, token: String?): HttpResult { deleted = url; return HttpResult(200, emptyList(), "{}".toByteArray()) }
    }

    private fun postJson(id: String, text: String, at: Long, chId: String = ch) =
        """{"id":"$id","channel_id":"$chId","user_id":"$user","root_id":"","message":${JSONObject.quote(text)},"type":"","create_at":$at,"update_at":$at,"delete_at":0,"is_pinned":false}""".toByteArray()
    private fun pageJson(vararg items: Triple<String, String, Long>): ByteArray {
        val order = JSONArray(); val posts = JSONObject()
        items.forEach { (pid, msg, at) -> order.put(pid); posts.put(pid, JSONObject(String(postJson(pid, msg, at)))) }; return JSONObject().put("order", order).put("posts", posts).toString().toByteArray()
    }
    private fun ok(body: ByteArray) = HttpResult(200, emptyList(), body)
    private fun expectErr(kind: String, block: () -> Unit) {
        try { block(); fail("expected MessagingException $kind") } catch (e: MessagingException) { assertEquals(kind, e.kind) }
    }

    @Test fun unnamedDirectMessagesUseOnlyTheRequestedPeer() {
        val peer = id()
        val fake = FakeTransport()
        fake.getFn = { ok("""[{"id":"$ch","team_id":"","type":"D","display_name":"Direct Message","name":"${user}__${peer}","header":"","purpose":"","last_post_at":6}]""".toByteArray()) }
        fake.postFn = { url, body ->
            assertTrue(url.endsWith("/users/ids"))
            assertEquals(JSONArray(listOf(peer)).toString(), String(body))
            ok("""[{"id":"$peer","username":"Alice"}]""".toByteArray())
        }
        val controller = MessagingController("https://example.test", { "jwt" }, fake, selfUserId = user)
        assertEquals("Alice", controller.listChannels().single().displayName)
        fake.postFn = { _, _ -> throw SocketTimeoutException() }
        assertEquals("Direct message · ${ch.takeLast(5)}", controller.listChannels().single().displayName)
    }

    @Test fun channelsUnreadAndMissingToken() {
        val dm = id(); val fake = FakeTransport()
        fake.getFn = { url ->
            if (url.contains("/unread")) ok("""{"team_id":"$team","msg_count":7,"mention_count":3}""".toByteArray())
            else ok("""[{"id":"$ch","team_id":"$team","type":"O","display_name":"Town","name":"town","header":"","purpose":"","last_post_at":5},{"id":"$dm","team_id":"","type":"D","display_name":"","name":"dm","header":"","purpose":"","last_post_at":6}]""".toByteArray())
        }
        val c = MessagingController("https://example.test", { "jwt" }, fake)
        val list = c.listChannels(); val u = c.fetchTeamUnread(team); assertEquals(2, list.size); assertEquals("O", list[0].channelType); assertEquals("D", list[1].channelType); assertEquals("", list[1].teamId)
        assertEquals(2, c.snapshotChannels().size); assertEquals(7L, u.msgCount); assertEquals(3L, u.mentionCount); assertEquals(7L, c.unreadFor(team)); fake.postFn = { _, _ -> ok("{}".toByteArray()) }
        assertTrue(c.markViewed(ch, team)); assertTrue(c.markViewed(dm, "")); assertTrue(c.markViewed(dm))
        assertEquals(dm, fake.posts.last().second.getString("channel_id")); assertTrue(fake.posts.last().first.endsWith("/api/v4/channels/members/me/view"))
        val anon = MessagingController("https://example.test", { null }, fake); expectErr("unauthorized") { anon.listChannels() }; assertEquals(2, fake.gets.size)
    }

    @Test fun paginationMergesWithoutDupesAndShrinksOnOversize() {
        val p1 = id(); val p2 = id(); val p3 = id(); val fake = FakeTransport()
        fake.getFn = { url ->
            when (fake.gets.size) {
                1 -> HttpResult(200, emptyList(), ByteArray(4 * 1024 * 1024 + 1)) // over 4 MiB PostPage cap -> InputTooLarge
                2 -> ok(pageJson(Triple(p1, "one", 300L), Triple(p2, "two", 200L)))
                else -> ok(pageJson(Triple(p2, "two", 200L), Triple(p3, "three", 100L)))
            }
        }
        val c = MessagingController("https://example.test", { "jwt" }, fake); val first = c.loadChannelPage(ch, null, 60)
        assertEquals(listOf(p1, p2), first.map { it.id }); assertTrue(fake.gets[1].contains("per_page=30"))
        val second = c.loadChannelPage(ch, p2, 60)
        assertEquals(listOf(p1, p2, p3), second.map { it.id }); assertEquals(3, second.map { it.id }.distinct().size)
        assertEquals(p3, c.oldestCursor(ch)); assertFalse(c.hasMore(ch)); assertTrue(fake.gets[2].contains("before=$p2") && fake.gets[2].contains("per_page=60"))
        assertFalse(fake.gets[2].contains("?page=") || fake.gets[2].contains("&page="))
        val f2 = FakeTransport(); var n2 = 0
        f2.getFn = { n2++; if (n2 == 1) throw BodyTooLargeException(5 * 1024 * 1024, 4 * 1024 * 1024) else ok(pageJson(Triple(p1, "one", 300L))) }; assertEquals(listOf(p1), MessagingController("https://example.test", { "jwt" }, f2).loadChannelPage(ch, null, 60).map { it.id }); assertTrue(f2.gets[1].contains("per_page=30"))
    }

    @Test fun ambiguousRetryReusesKeyAndForbiddenDropsBubble() {
        val pid = id(); val fake = FakeTransport(); var calls = 0
        fake.postFn = { _, body -> calls++; if (calls == 1) throw SocketTimeoutException("simulated drop") else ok(postJson(pid, JSONObject(String(body)).getString("message"), 500L)) }
        val c = MessagingController("https://example.test", { "jwt" }, fake)
        expectErr("network") { c.sendMessage(ch, "retry me") }
        val failed = c.snapshotMessages(ch).single(); val key = failed.clientMsgId!!; assertEquals("failed", failed.sendState); assertEquals("retry me", failed.text); assertTrue(failed.id.startsWith("pending:"))
        c.retryMessage(key); val sent = c.snapshotMessages(ch).single()
        assertEquals(pid, sent.id); assertEquals("sent", sent.sendState)
        assertEquals(key, fake.posts[0].second.getString("client_msg_id")); assertEquals(key, fake.posts[1].second.getString("client_msg_id"))
        fake.postFn = { _, _ -> HttpResult(403, emptyList(), ByteArray(0)) }; repeat(70) { expectErr("forbidden") { c.sendMessage(ch, "rejected") } }
        assertTrue(c.snapshotMessages(ch).none { it.text == "rejected" })
    }

    @Test fun nonRetryableRejectionAbandonsKeyWithoutWipingCompleted() {
        val pid = id(); val fake = FakeTransport(); val outbox = FfiOutboxTracker(); fake.postFn = { _, _ -> ok(postJson(pid, "ok-msg", 100L)) }
        val c = MessagingController("https://example.test", { "jwt" }, fake, outbox); c.sendMessage(ch, "ok-msg"); assertTrue(outbox.isCompletedPost(pid))
        fake.postFn = { _, _ -> HttpResult(400, emptyList(), ByteArray(0)) }; repeat(70) { expectErr("invalid_request") { c.sendMessage(ch, "rejected") }; assertFalse(outbox.isPending(fake.posts.last().second.getString("client_msg_id"))) }
        assertEquals(0L, outbox.pendingLen()); assertTrue(outbox.isCompletedPost(pid)); assertTrue(c.snapshotMessages(ch).none { it.text == "rejected" })
    }    @Test fun optimisticWhileInFlightEchoDedupAnd500Cap() {
        val entered = CountDownLatch(1); val release = CountDownLatch(1); val fake = FakeTransport(); val pid = id(); val serverPost = postJson(pid, "in flight", System.currentTimeMillis())
        fake.postFn = { _, _ -> entered.countDown(); release.await(5, TimeUnit.SECONDS); ok(serverPost) }
        val c = MessagingController("https://example.test", { "jwt" }, fake); val keyRef = AtomicReference<String>(); val err = AtomicReference<Throwable?>()
        val t = Thread { try { keyRef.set(c.sendMessage(ch, "in flight")) } catch (e: Throwable) { err.set(e) } }
        t.start(); assertTrue(entered.await(5, TimeUnit.SECONDS)); assertEquals("sending", c.snapshotMessages(ch).single().sendState)
        release.countDown(); t.join(5000); assertNull(err.get()); val confirmed = parsePost(serverPost)
        c.applyIncomingPost(confirmed); c.applyIncomingPost(confirmed)
        assertEquals(1, c.snapshotMessages(ch).count { it.id == pid })
        for (i in 1..600) c.applyIncomingPost(parsePost(postJson(id(), "m$i", i.toLong())))
        assertEquals(500, c.snapshotMessages(ch).size)
    }

    @Test fun concurrentWsSurvivesPageLoadShortPageHasMoreAndUpdateGuard() {
        val p1 = id(); val wsPid = id(); val fake = FakeTransport(); lateinit var c: MessagingController; var calls = 0
        fake.getFn = { _ -> calls++; if (calls == 1) ok(pageJson(Triple(p1, "page", 100L))) else { c.applyIncomingPost(parsePost(postJson(wsPid, "ws-live", 200L))); ok(pageJson()) } }
        c = MessagingController("https://example.test", { "jwt" }, fake)
        assertEquals(listOf(p1), c.loadChannelPage(ch, null, 2).map { it.id }); assertFalse(c.hasMore(ch))
        assertEquals(listOf(wsPid), c.loadChannelPage(ch, null, 2).map { it.id }); assertEquals(wsPid, c.oldestCursor(ch)); assertFalse(c.hasMore(ch))
        c.applyIncomingPost(parsePost(postJson(wsPid, "older-edit", 50L))); assertEquals("ws-live", c.snapshotMessages(ch).single().text)
        fake.getFn = { _ -> ok(pageJson(Triple(p1, "a", 100L), Triple(wsPid, "b", 200L))) }
        assertEquals(2, c.loadChannelPage(ch, null, 2).size); assertTrue(c.hasMore(ch))
    }

    @Test fun editDeletePlainTextAndErrorKeepsCache() {
        val pid = id(); val fake = FakeTransport(); fake.getFn = { ok(pageJson(Triple(pid, "<script>alert(1)</script>", 100L))) }
        val c = MessagingController("https://example.test", { "jwt" }, fake); assertEquals("<script>alert(1)</script>", c.loadChannelPage(ch).single().text)
        fake.putResult = ok(postJson(pid, "edited", 200L)); assertTrue(c.editMessage(pid, "edited")); assertEquals("edited", c.snapshotMessages(ch).single().text); assertEquals("a\nb\tc", displayText("a\u0000\u0007\nb\tc"))
        fake.getFn = { HttpResult(403, emptyList(), ByteArray(0)) }
        expectErr("forbidden") { c.loadChannelPage(ch) }
        assertEquals("forbidden", c.lastErrorKind()); assertEquals("edited", c.snapshotMessages(ch).single().text)
        assertTrue(c.deleteMessage(pid)); assertTrue(c.snapshotMessages(ch).isEmpty())
        assertEquals(true, fake.deleted!!.endsWith("/api/v4/posts/$pid"))
    }
}
