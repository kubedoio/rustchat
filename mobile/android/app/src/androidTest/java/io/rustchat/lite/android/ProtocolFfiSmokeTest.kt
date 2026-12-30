package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.classifyHttpStatus
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.parseChannel
import uniffi.rustchat_lite_ffi.parseChannelList
import uniffi.rustchat_lite_ffi.parseClientCapabilities
import uniffi.rustchat_lite_ffi.parsePost
import uniffi.rustchat_lite_ffi.parsePostPage
import uniffi.rustchat_lite_ffi.parseSessionList
import uniffi.rustchat_lite_ffi.parseStatusList
import uniffi.rustchat_lite_ffi.parseTeamList
import uniffi.rustchat_lite_ffi.parseTeamUnread
import uniffi.rustchat_lite_ffi.parseWsEvent
import uniffi.rustchat_lite_ffi.postsPageQuery
import uniffi.rustchat_lite_ffi.shrinkPerPageOnOversize

@RunWith(AndroidJUnit4::class)
class ProtocolFfiSmokeTest {
    private val userA = "q5ozsccp1jyotk5sg8izac69cc"
    private val userB = "6ri3pmiusb8wfk44gpicmqb9oc"
    private val channelO = "huoo8q3h13ntfy8shhtm5amtwo"
    private val post1 = "ne9rk39eucjp8jnsejubef4yyy"
    private val post2 = "b1698bmuqtr9jbi58mo5u1y4ao"
    private val teamId = "yyyyyyyyyyyyyyyyyyyyyyyyyy"
    private val chanDId = "rrrrrrrrrrrrrrrrrrrrrrrrrr"
    private val sessionId = "eeeeeeeeeeeeeeeeeeeeeeeeee"
    private val uuid = "123e4567-e89b-12d3-a456-426614174000"

    private fun String.utf8() = toByteArray(Charsets.UTF_8)
    private fun channelJson(id: String = channelO, type: String = "O", team: String = teamId) =
        """{"id":"$id","team_id":"$team","type":"$type","display_name":"Disp $type","name":"name-$type","header":"Header H","purpose":"Purpose P","last_post_at":77}"""
    private fun postJson(id: String, created: Long) =
        """{"id":"$id","channel_id":"$channelO","user_id":"$uuid","root_id":"$post2","message":"hello $id","type":"custom","create_at":$created,"update_at":202,"delete_at":0,"is_pinned":true}"""
    private fun expectFfi(block: () -> Unit): FfiException {
        try { block(); fail("expected FfiException"); throw AssertionError() }
        catch (e: FfiException) { return e }
    }

    @Test fun channelsPostsAndPages() {
        for (id in listOf(userA, userB, channelO, post1, post2, teamId, chanDId, sessionId)) assertEquals(id, normalizeId(id))
        assertEquals(post1, normalizeId(uuid))
        val ch = parseChannel(channelJson(id = channelO.uppercase()).utf8())
        assertEquals(channelO, ch.id); assertEquals(teamId, ch.teamId); assertTrue(ch.teamId.isNotEmpty())
        assertEquals("O", ch.channelType); assertEquals("Disp O", ch.displayName); assertEquals("name-O", ch.name)
        assertEquals("Header H", ch.header); assertEquals("Purpose P", ch.purpose); assertEquals(77L, ch.lastPostAt)
        val p = parsePost(postJson(post1, 101).utf8())
        assertEquals(post1, p.id); assertEquals(channelO, p.channelId); assertEquals(post1, p.userId)
        assertEquals(post2, p.rootId); assertNotEquals(p.channelId, p.rootId); assertEquals("custom", p.postType)
        assertEquals(101L, p.createAt); assertEquals(202L, p.updateAt); assertTrue(p.isPinned)
        for (order in listOf(listOf(post1, post2), listOf(post2, post1))) {
            val map = mapOf(post1 to postJson(post1, 200), post2 to postJson(post2, 100))
            val postsObj = map.entries.joinToString(",", "{", "}") { (k, v) -> "\"$k\":$v" }
            val ordArr = order.joinToString(",", "[", "]") { "\"$it\"" }
            val page = parsePostPage("""{"order":$ordArr,"posts":$postsObj}""".utf8())
            assertEquals(order, page.order); assertEquals(order, page.posts.map { it.id })
            page.posts.forEachIndexed { i, post -> assertEquals(page.order[i], post.id) }
            assertEquals(post2, page.oldestPostId); assertEquals(post1, page.newestPostId)
        }
        val channels = parseChannelList("[${channelJson()},${channelJson(chanDId, "D", "")}]".utf8())
        assertEquals(2, channels.size); assertEquals(teamId, channels[0].teamId)
        assertEquals("D", channels[1].channelType); assertEquals("", channels[1].teamId)
        assertTrue(expectFfi { parseChannel(channelJson(type = "X").utf8()) } is FfiException.InvalidInput)
    }

    @Test fun teamsUnreadStatusesAndSessions() {
        val teams = parseTeamList("""[{"id":"$teamId","name":"team-name","display_name":"Team Disp","type":"O"}]""".utf8())
        assertEquals(1, teams.size); assertEquals(teamId, teams[0].id); assertEquals("O", teams[0].teamType)
        assertEquals("team-name", teams[0].name); assertEquals("Team Disp", teams[0].displayName)
        val unread = parseTeamUnread("""{"team_id":"$teamId","msg_count":7,"mention_count":3}""".utf8())
        assertEquals(teamId, unread.teamId); assertEquals(7L, unread.msgCount); assertEquals(3L, unread.mentionCount)
        val st = parseStatusList("""[{"user_id":"$userA","status":"dnd","manual":true,"last_activity_at":12345}]""".utf8())
        assertEquals(userA, st[0].userId); assertEquals("dnd", st[0].status); assertTrue(st[0].manual); assertEquals(12345L, st[0].lastActivityAt)
        val sessions = parseSessionList("""[{"id":"$sessionId","user_id":"$userA","device_id":"dev-1","create_at":10,"expires_at":20,"last_activity_at":15,"is_oauth":false,"token":""},{"id":"$sessionId","user_id":"$userB","device_id":"dev-2","create_at":11,"expires_at":21,"last_activity_at":16,"is_oauth":true,"token":""}]""".utf8())
        assertEquals(2, sessions.size); val s = sessions[1]
        assertEquals(sessionId, s.id); assertEquals(userB, s.userId); assertNotEquals(s.id, s.userId)
        assertEquals("dev-2", s.deviceId); assertEquals(11L, s.createAt); assertEquals(21L, s.expiresAt); assertEquals(16L, s.lastActivityAt)
        assertFalse(sessions[0].isOauth); assertTrue(s.isOauth)
        assertTrue(expectFfi { parseSessionList("""[{"id":"$sessionId","user_id":"$userA","device_id":"d","create_at":1,"expires_at":2,"last_activity_at":3,"is_oauth":false,"token":"nonempty-token"}]""".utf8()) } is FfiException.InvalidInput)
    }

    @Test fun capabilitiesAndHttpStatus() {
        val cap = parseClientCapabilities("""{"Version":"9.5.0","OpenId":"true","GoogleOAuth":"false","Office365OAuth":"false"}""".utf8())
        assertEquals("9.5.0", cap.mmVersion); assertTrue(cap.oidc); assertFalse(cap.googleOauth); assertFalse(cap.office365Oauth)
        assertTrue(expectFfi { parseClientCapabilities("""{"Version":"9.4.0","OpenId":"true"}""".utf8()) } is FfiException.InvalidInput)
        assertTrue(classifyHttpStatus(200, null, "1").ok)
        val un = classifyHttpStatus(200, null, "unsupported")
        assertFalse(un.ok); assertEquals("unsupported", un.kind); assertFalse(un.retryable)
        val rl = classifyHttpStatus(429, "30", null)
        assertTrue(rl.retryable); assertEquals(30000L, rl.retryAfterMs)
        assertEquals("unsupported", classifyHttpStatus(501, null, null).kind)
        val srv = classifyHttpStatus(503, null, null); assertEquals("server", srv.kind); assertTrue(srv.retryable)
        val bad = classifyHttpStatus(-1, null, null)
        assertFalse(bad.ok); assertEquals("malformed_response", bad.kind); assertFalse(bad.retryable)
    }

    @Test fun wsEventsQueriesAndErrorVariants() {
        val hello = parseWsEvent("""{"event":"hello","seq":0,"data":{"connection_id":"conn-1","server_version":"9.5.0"}}""".utf8())
        assertEquals("hello", hello.kind); assertEquals("conn-1", hello.connectionId); assertEquals(0L, hello.seq); assertFalse(hello.isSnapshotRefresh)
        val inner = postJson(post1, 200).replace("\"", "\\\"")
        val posted = parseWsEvent("""{"event":"posted","seq":5,"data":{"post":"$inner","channel_type":"O","sender_name":"alice"}}""".utf8())
        assertEquals("posted", posted.kind); assertEquals(post1, posted.post?.id); assertFalse(posted.isSnapshotRefresh)
        val resync = parseWsEvent("""{"event":"resync_required","seq":9,"data":{"reason":"session_expired","connection_id":"conn-1","last_seq":8}}""".utf8())
        assertEquals("resync_required", resync.kind); assertTrue(resync.isSnapshotRefresh); assertEquals("session_expired", resync.reason)
        val other = parseWsEvent("""{"event":"future_event","seq":10}""".utf8())
        assertEquals("other", other.kind); assertEquals("future_event", other.eventName)
        assertEquals("?per_page=60", postsPageQuery(null, null, 60))
        assertEquals("?per_page=200&before=$post1", postsPageQuery(post1, null, 500))
        assertEquals(30L, shrinkPerPageOnOversize(60))
        assertTrue(expectFfi { postsPageQuery(post1, post2, 60) } is FfiException.InvalidInput)
        assertTrue(expectFfi { parseChannel(channelJson(id = "bad").utf8()) } is FfiException.InvalidId)
        assertTrue(expectFfi { parseClientCapabilities(ByteArray(65537)) } is FfiException.InputTooLarge)
        assertTrue(expectFfi { parseChannel("{broken".utf8()) } is FfiException.InvalidJson)
    }
}
