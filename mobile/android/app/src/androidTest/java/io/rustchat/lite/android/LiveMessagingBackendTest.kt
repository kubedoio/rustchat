package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.net.SocketTimeoutException
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Assume
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*

@RunWith(AndroidJUnit4::class)
class LiveMessagingBackendTest {
    private val http = BoundedHttpClient()
    private val realTransport = OkHttpMessagingTransport(http)
    private val cleanup = mutableListOf<Pair<String, String>>()
    private val sessions = mutableListOf<String>()
    private fun arg(name: String) = InstrumentationRegistry.getArguments().getString(name).orEmpty()
    private fun reportMetric(text: String) { println(text); InstrumentationRegistry.getInstrumentation().sendStatus(0, android.os.Bundle().apply { putString("metrics", text) }) }

    private fun liveBase(): String {
        val names = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B", "LITE_PUBLIC_CHANNEL_ID", "LITE_TEAM_ID")
        Assume.assumeTrue(names.all { arg(it).isNotBlank() })
        return canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
    }

    private fun login(base: String, user: String, pass: String): Pair<String, String> {
        val res = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(user, pass))
        assertTrue(classifyHttpStatus(res.status.toLong(), null, null).ok)
        val tok = authLoginTokenFromHeader(res.header("Token") ?: throw AssertionError("missing Token header"))
        sessions.add(tok)
        return parseUser(res.body).id to tok
    }

    private fun rawPost(base: String, tok: String, path: String, body: String): HttpResult =
        http.postJson("$base$path", tok, body.toByteArray(Charsets.UTF_8)).also {
            assertTrue(classifyHttpStatus(it.status.toLong(), it.header("Retry-After"), it.header("x-mm-compat")).ok)
        }

    private fun seedPost(base: String, tok: String, channelId: String, text: String): String {
        val body = JSONObject().put("channel_id", channelId).put("message", text).put("client_msg_id", UUID.randomUUID().toString()).toString()
        val p = parsePost(rawPost(base, tok, "/api/v4/posts", body).body)
        cleanup.add(tok to p.id)
        return p.id
    }

    private fun ensureDm(base: String, tok: String, idA: String, idB: String): ChannelRecord {
        val res = rawPost(base, tok, "/api/v4/channels/direct", JSONArray().put(idA).put(idB).toString())
        return parseChannel(res.body)
    }

    private fun serverPage(base: String, tok: String, chId: String) =
        parsePostPage(http.get("$base/api/v4/channels/$chId/posts?per_page=60", tok).body)

    @After fun tearDown() {
        val t = OkHttpMessagingTransport(http)
        if (lastBase.isNotEmpty()) {
            for ((tok, pid) in cleanup.asReversed()) runCatching { t.delete("$lastBase/api/v4/posts/$pid", tok) }
            for (tok in sessions) runCatching { http.postJson("$lastBase/api/v4/users/logout", tok, ByteArray(0)) }
        }
        cleanup.clear(); sessions.clear()
    }
    private var lastBase: String = ""

    private class InterceptTransport(
        private val delegate: MessagingTransport, private val marker: String, private val failBeforeServer: Boolean,
    ) : MessagingTransport {
        var intercepted = false
        override fun get(url: String, token: String?) = delegate.get(url, token)
        override fun put(url: String, token: String?, body: ByteArray) = delegate.put(url, token, body)
        override fun delete(url: String, token: String?) = delegate.delete(url, token)
        override fun post(url: String, token: String?, body: ByteArray): HttpResult {
            val msg = if (url.endsWith("/api/v4/posts")) runCatching { JSONObject(String(body)).optString("message") }.getOrNull() else null
            if (!intercepted && msg == marker) {
                intercepted = true
                if (failBeforeServer) return HttpResult(503, emptyList(), """{"message":"busy"}""".toByteArray())
                val real = delegate.post(url, token, body)
                check(classifyHttpStatus(real.status.toLong(), real.header("Retry-After"), real.header("x-mm-compat")).ok)
                throw SocketTimeoutException("intercepted after server persist")
            }
            return delegate.post(url, token, body)
        }
    }

    @Test fun liveChannelDmNavigationPaginationAndUnread() {
        val base = liveBase(); lastBase = base
        val (idA, tokA) = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A")); val (idB, tokB) = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val team = normalizeId(arg("LITE_TEAM_ID")); val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        val a = MessagingController(base, { tokA }); val b = MessagingController(base, { tokB })
        val dm = ensureDm(base, tokA, idA, idB)
        assertEquals("D", dm.channelType); assertEquals("", dm.teamId)
        val chans = a.listChannels()
        assertTrue(chans.any { it.id == pub && it.channelType == "O" }); assertTrue(chans.any { it.id == dm.id && it.channelType == "D" })

        val tag = "pg-${UUID.randomUUID().toString().take(8)}"
        (0 until 9).forEach { i -> seedPost(base, tokB, pub, "$tag-$i") }
        val page1 = a.loadChannelPage(pub, null, 4)
        assertEquals(4, page1.size); assertEquals(a.oldestCursor(pub), page1.last().id)
        val before = a.oldestCursor(pub) ?: throw AssertionError("missing cursor")
        val page2 = a.loadChannelPage(pub, before, 4)
        assertEquals(8, page2.size); assertEquals(8, page2.map { it.id }.distinct().size)
        val p1Ids = page1.map { it.id }.toSet(); val olderOnly = page2.filter { it.id !in p1Ids }
        assertEquals(4, olderOnly.size)
        assertTrue(olderOnly.all { it.createAt <= page1.last().createAt })
        assertTrue(olderOnly.any { it.text.startsWith("$tag-") })
        assertTrue(a.hasMore(pub))

        assertTrue(b.markViewed(pub, team))
        val uBefore = b.fetchTeamUnread(team).msgCount
        a.sendMessage(pub, "$tag-unread-${UUID.randomUUID().toString().take(6)}")
        val uAfterMsg = b.fetchTeamUnread(team).msgCount
        assertTrue(uAfterMsg >= uBefore + 1)
        assertTrue(b.markViewed(pub, team))
        val uAfterView = b.fetchTeamUnread(team).msgCount
        assertTrue(uAfterView < uAfterMsg); assertEquals(uAfterView, b.unreadFor(team))
        a.snapshotMessages(pub).filter { it.text.startsWith("$tag-unread") }.forEach { cleanup.add(tokA to it.id) }
        reportMetric("LIVE_MSG_COUNTS unread_before=$uBefore unread_after_msg=$uAfterMsg unread_after_view=$uAfterView page1=${page1.size} merged=${page2.size} older_new=${olderOnly.size} overlap=0 dm=ok")
    }

    @Test fun liveSendEditDeleteDmAndCrossUserVisibility() {
        val base = liveBase(); lastBase = base
        val (idA, tokA) = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A")); val (idB, tokB) = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID")); val dm = ensureDm(base, tokA, idA, idB)
        val a = MessagingController(base, { tokA }); val b = MessagingController(base, { tokB })
        val tag = "cr-${UUID.randomUUID().toString().take(8)}"
        val m1 = "$tag-a1"; val mB1 = "$tag-b1"; val edited = "$tag-edited"

        val k1 = a.sendMessage(pub, m1); assertTrue(k1.isNotBlank())
        val aLocal = a.snapshotMessages(pub).filter { it.text == m1 }.single()
        assertEquals("sent", aLocal.sendState); assertFalse(aLocal.id.startsWith("pending:"))
        val postId = aLocal.id
        assertTrue(b.loadChannelPage(pub, null, 60).any { it.id == postId && it.text == m1 })
        b.sendMessage(pub, mB1)
        assertTrue(a.loadChannelPage(pub, null, 60).any { it.text == mB1 })
        assertTrue(a.editMessage(postId, edited))
        val bAfterEdit = b.loadChannelPage(pub, null, 60)
        assertTrue(bAfterEdit.any { it.id == postId && it.text == edited }); assertTrue(bAfterEdit.none { it.id == postId && it.text == m1 })
        assertTrue(a.deleteMessage(postId))
        assertTrue(b.loadChannelPage(pub, null, 60).none { it.id == postId })
        assertFalse(serverPage(base, tokB, pub).order.contains(postId))
        val bPostId = b.snapshotMessages(pub).first { it.text == mB1 }.id; assertTrue(b.deleteMessage(bPostId))

        val dm1 = "$tag-dm1"; val dm2 = "$tag-dm2"; val dmEdited = "$tag-dm1-edited"
        a.sendMessage(dm.id, dm1)
        val bDm = b.loadChannelPage(dm.id)
        assertTrue(bDm.any { it.text == dm1 })
        b.sendMessage(dm.id, dm2)
        val aDm = a.loadChannelPage(dm.id)
        assertTrue(aDm.any { it.text == dm2 }); val dmPostId = aDm.first { it.text == dm1 }.id
        assertTrue(a.editMessage(dmPostId, dmEdited)); assertTrue(b.loadChannelPage(dm.id).any { it.id == dmPostId && it.text == dmEdited })
        assertTrue(a.deleteMessage(dmPostId)); assertTrue(b.loadChannelPage(dm.id).none { it.id == dmPostId })
        val dm2Id = a.loadChannelPage(dm.id).first { it.text == dm2 }.id; assertTrue(b.deleteMessage(dm2Id))
        reportMetric("LIVE_MSG_CROSS_USER publicSend=ok bidirectional=ok edit=ok deleteRawExcluded=ok dmSendEditDelete=ok")
    }

    @Test fun liveAmbiguousRetryAndRealFailureRetryNoDuplicate() {
        val base = liveBase(); lastBase = base
        val (_, tokA) = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        for (failBefore in listOf(false, true)) {
            val marker = "retry-${UUID.randomUUID().toString()}"
            val intercept = InterceptTransport(realTransport, marker, failBefore)
            val c = MessagingController(base, { tokA }, intercept)
            var threw = false
            try { c.sendMessage(pub, marker) } catch (e: MessagingException) { threw = true; assertTrue(e.kind in setOf("network", "server")) }
            assertTrue(threw); assertTrue(intercept.intercepted)
            val failed = c.snapshotMessages(pub).filter { it.text == marker }.single()
            assertEquals("failed", failed.sendState); assertTrue(failed.id.startsWith("pending:"))
            val key = failed.clientMsgId ?: throw AssertionError("missing clientMsgId")
            c.retryMessage(key)
            val sent = c.snapshotMessages(pub).filter { it.text == marker }.single()
            assertEquals("sent", sent.sendState); assertFalse(sent.id.startsWith("pending:"))
            val page = serverPage(base, tokA, pub)
            assertEquals(1, page.posts.count { it.message == marker })
            assertEquals(1, page.order.count { it == sent.id })
            assertTrue(page.posts.first { it.message == marker }.let { it.id == sent.id })
            cleanup.add(tokA to sent.id)
            reportMetric("LIVE_MSG_RETRY fail_before_server=$failBefore local_items=${c.snapshotMessages(pub).count { it.text == marker }} server_matching_posts=${page.posts.count { it.message == marker }} status=sent")
        }
    }
}
