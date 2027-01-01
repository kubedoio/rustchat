package io.rustchat.lite.android

import android.view.ViewGroup
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*

private fun ok(body: String) = HttpResult(200, emptyList(), body.toByteArray())

@RunWith(AndroidJUnit4::class)
class PresenceMentionTest {
    @get:Rule val composeRule = createAndroidComposeRule<androidx.activity.ComponentActivity>()
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val createdStates = mutableListOf<LiteAppState>()
    private fun id() = normalizeId(UUID.randomUUID().toString())
    private fun waitUntil(ms: Long, cond: () -> Boolean) = (0 until ms step 50).firstOrNull { cond() || run { Thread.sleep(50); false } } != null || cond()

    @After fun tearDown() {
        createdStates.forEach { runCatching { it.close() } }; createdStates.clear()
        runCatching { SecureSessionStore(context).clearAll() }
    }

    private fun channelJson(cid: String, team: String, type: String, name: String, display: String) =
        JSONObject().put("id", cid).put("team_id", team).put("type", type).put("display_name", display)
            .put("name", name).put("header", "").put("purpose", "").put("last_post_at", 1L).toString()

    private fun postPageJson(cid: String, sender: String, text: String): ByteArray {
        val pid = id()
        val p = JSONObject().put("id", pid).put("channel_id", cid).put("user_id", sender).put("root_id", "")
            .put("message", text).put("type", "").put("create_at", 10L).put("update_at", 10L).put("delete_at", 0L).put("is_pinned", false)
        return JSONObject().put("order", JSONArray().put(pid)).put("posts", JSONObject().put(pid, p)).toString().toByteArray()
    }

    private class FakeMsgTransport : MessagingTransport {
        val routes = ConcurrentHashMap<String, HttpResult>()
        val posts = java.util.Collections.synchronizedList(mutableListOf<Pair<String, String>>())
        val statusBodies = java.util.Collections.synchronizedList(mutableListOf<String>())
        val gets = java.util.Collections.synchronizedList(mutableListOf<String>())
        val statuses = ConcurrentHashMap<String, String>()
        override fun get(url: String, token: String?): HttpResult {
            gets.add(url)
            val key = when {
                url.contains("/channels/members") -> "members"
                url.contains("/teams/unread") -> "teamUnread"
                url.contains("/posts") -> "posts"
                url.contains("/users/me/channels") -> "channels"
                else -> "other"
            }
            return routes[key] ?: HttpResult(404, emptyList(), ByteArray(0))
        }
        override fun post(url: String, token: String?, body: ByteArray): HttpResult {
            posts.add(url to String(body))
            if (url.endsWith("/users/status/ids")) {
                val raw = String(body); statusBodies.add(raw)
                val ids = JSONObject(raw).getJSONArray("user_ids")
                val out = JSONArray()
                for (i in 0 until ids.length()) {
                    val uid = ids.getString(i); val st = statuses[uid] ?: continue
                    out.put(JSONObject().put("user_id", uid).put("status", st).put("manual", false).put("last_activity_at", 5L))
                }
                return ok(out.toString())
            }
            return ok("{}")
        }
        override fun put(url: String, token: String?, body: ByteArray) = ok("{}")
        override fun delete(url: String, token: String?) = ok("{}")
    }

    private fun nsKey(origin: String, uid: String) = "lite:v1:${canonicalServerOrigin(origin, true)}|$uid"

    private fun makeState(origin: String, key: String, uid: String, token: String, ft: MessagingTransport): LiteAppState {
        val store = SecureSessionStore(context); store.save(StoredSession(nsKey(origin, uid), origin, uid, token))
        val machine = FfiSessionMachine()
        val fakeAuthHttp = object : AuthTransport {
            override fun post(u: String, t: String?, b: ByteArray, m: Int) = ok("{}")
            override fun get(u: String, t: String?, m: Int) = ok("""{"id":"$uid","username":"userA"}""")
        }
        val auth = AuthSessionController(context, machine = machine, store = store, http = fakeAuthHttp, allowInsecureLocal = true)
        return LiteAppState(context, machine = machine, store = store, auth = auth, allowInsecureLocal = true, msgTransport = ft).also { createdStates.add(it) }
    }

    @Test fun controllerStatusAndMentionSourcesAreBoundedAndSeparate() {
        val ch = id(); val ch2 = id(); val team = id(); val u1 = id(); val u2 = id()
        val ft = FakeMsgTransport()
        ft.routes["teamUnread"] = ok("""[{"team_id":"$team","msg_count":9,"mention_count":4}]""")
        ft.routes["members"] = ok("""[{"channel_id":"$ch","msg_count":9,"mention_count":3},{"channel_id":"$ch2","msg_count":0,"mention_count":0}]""")
        val c = MessagingController("https://example.test", { "jwt" }, ft)
        val tm = c.fetchTeamUnreads()
        assertEquals(4L, tm[team]); assertEquals(9L, c.unreadFor(team))
        val cm = c.fetchChannelMentions(listOf(team, team))
        assertEquals(9, cm[ch]?.msgCount); assertEquals(3, cm[ch]?.mentionCount); assertEquals(0, cm[ch2]?.mentionCount)
        assertEquals(1, ft.gets.count { it.contains("/channels/members") }) // duplicate team ids deduped
        assertNull(c.applyPostUnread(ch, -1, 2)); assertNull(c.applyPostUnread(ch, 1, null))
        assertEquals(9 to 2, c.applyPostUnread(ch, null, 2))
        assertEquals(4 to 2, c.applyPostUnread(ch, 4, 2))
        assertEquals(4, c.snapshotChannelMsgCounts()[ch])
        assertTrue(c.markViewed(ch, team)); assertNull(c.snapshotChannelMsgCounts()[ch]); assertEquals(0, c.snapshotMentions()[ch] ?: 0)
        assertFalse(c.applyStatusUpdate(u1, "has whitespace")); assertFalse(c.applyStatusUpdate(u1, "line\nbreak")); assertFalse(c.applyStatusUpdate(u1, ""))
        assertTrue(c.applyStatusUpdate(u1, "online")); assertEquals("online", c.statusFor(u1))
        for (i in 0 until 250) c.applyStatusUpdate(normalizeId(UUID.nameUUIDFromBytes("u$i".toByteArray()).toString()), "away")
        assertTrue(c.snapshotPresence().size <= MessagingController.MAX_PRESENCE_ENTRIES)
        ft.statuses[u1] = "dnd"; ft.statuses[u2] = "away"
        val fetched = c.fetchStatuses(listOf(u1, u1, u2, "not-an-id"))
        assertEquals("dnd", fetched[u1]); assertEquals("away", fetched[u2])
        assertEquals(1, ft.statusBodies.size)
        val sentIds = JSONObject(ft.statusBodies[0]).getJSONArray("user_ids")
        assertEquals(2, sentIds.length()); assertEquals(u1, sentIds.getString(0)); assertEquals(u2, sentIds.getString(1))
    }

    @Test fun dmPeerDerivationAndPresenceLabelsArePlainAndBounded() {
        val self = id(); val peer = id()
        val pair = listOf(self, peer).sorted()
        assertEquals(peer, dmPeerUserId(ChannelRecord(id(), "", "D", "Bob", "${pair[0]}__${pair[1]}", "", "", 0L), self))
        assertEquals(peer, dmPeerUserId(ChannelRecord(id(), "", "D", "Bob", "dm_${pair[0]}_${pair[1]}", "", "", 0L), self))
        assertNull(dmPeerUserId(ChannelRecord(id(), id(), "O", "Town", "town", "", "", 0L), self))
        assertNull(dmPeerUserId(ChannelRecord(id(), "", "D", "Broken", "not-an-id", "", "", 0L), self))
        assertEquals("Online", presenceLabel("online")); assertEquals("Away", presenceLabel("away")); assertEquals("Do not disturb", presenceLabel("dnd")); assertEquals("Offline", presenceLabel("offline"))
        val hostile = presenceLabel("custom\u0000\u0007<script>\n\t" + "x".repeat(100))
        assertFalse(hostile.any { it.isISOControl() }); assertTrue(hostile.length <= 32); assertTrue(hostile.startsWith("custom<script>"))
    }

    @Test fun statePopulatesFromHttpClearsOnOpenAndClearsOnLogoutAndSwitch() {
        val self = id(); val peer = id(); val ch = id(); val dm = id(); val team = id()
        val dmName = listOf(self, peer).sorted().joinToString("__")
        val ft = FakeMsgTransport()
        ft.routes["channels"] = ok("""[${channelJson(ch, team, "O", "town", "Town Square")},${channelJson(dm, "", "D", dmName, "Bob")}]""")
        ft.routes["posts"] = HttpResult(200, emptyList(), postPageJson(ch, peer, "hi @alice"))
        ft.routes["teamUnread"] = ok("""[{"team_id":"$team","msg_count":5,"mention_count":3}]""")
        ft.routes["members"] = ok("""[{"channel_id":"$ch","msg_count":5,"mention_count":3}]""")
        ft.statuses[peer] = "online"
        val origin = "http://127.0.0.1:1"
        val st = makeState(origin, "keyA", self, "tok-A", ft); st.setForeground(false)
        st.startWorkspace(nsKey(origin, self), self, "alice")
        assertEquals("online", st.presenceByUser[peer]); assertEquals(3, st.mentionsByChannel[ch]); assertEquals(5, st.unreadByChannel[ch])
        assertEquals(3L, st.teamMentionsByTeam[team]); assertEquals(3, st.teamMentionTotal)
        assertNull(st.mentionsByChannel[dm])

        val oChannel = st.channels.first { it.id == ch }
        st.openChannel(oChannel)
        assertEquals("messages", st.screen); assertNull(st.mentionsByChannel[ch]); assertNull(st.unreadByChannel[ch])
        assertTrue(ft.posts.any { it.first.endsWith("/api/v4/channels/members/me/view") })

        ft.routes["channels"] = ok("""[]"""); ft.routes["teamUnread"] = ok("""[]"""); ft.routes["members"] = ok("""[]""")
        val uidB = id(); st.startWorkspace(nsKey(origin, uidB), uidB, "bob")
        assertTrue(st.presenceByUser.isEmpty()); assertTrue(st.mentionsByChannel.isEmpty()); assertTrue(st.teamMentionsByTeam.isEmpty()); assertEquals(0, st.teamMentionTotal)

        ft.routes["channels"] = ok("""[${channelJson(ch, team, "O", "town", "Town Square")}]""")
        ft.routes["members"] = ok("""[{"channel_id":"$ch","msg_count":5,"mention_count":3}]""")
        st.startWorkspace(nsKey(origin, self), self, "alice")
        assertEquals(3, st.mentionsByChannel[ch])
        st.logout()
        assertEquals("login", st.screen); assertTrue(st.presenceByUser.isEmpty()); assertTrue(st.mentionsByChannel.isEmpty()); assertTrue(st.teamMentionsByTeam.isEmpty()); assertEquals(0, st.teamMentionTotal)
    }

    @Test fun statusAndMentionEndpointFailuresDoNotBreakChannelLoad() {
        val self = id(); val team = id(); val ch = id()
        val ft = FakeMsgTransport()
        ft.routes["channels"] = ok("""[${channelJson(ch, team, "O", "town", "Town")}]""")
        ft.routes["teamUnread"] = HttpResult(501, emptyList(), ByteArray(0))
        val st = makeState("http://127.0.0.1:1", "key501", self, "tok", ft); st.setForeground(false)
        st.startWorkspace(nsKey("http://127.0.0.1:1", self), self, "alice")
        assertEquals(1, st.channels.size); assertEquals("channels", st.screen); assertNull(st.statusBanner); assertTrue(st.mentionsByChannel.isEmpty())
    }

    @Test fun liveWebSocketStatusAndPostUnreadUpdateComposeAndChannelViewClears() {
        val server = MockWebServer(); val serverWs = AtomicReference<WebSocket>()
        val self = id(); val peer = id(); val ch = id(); val postId = id()
        val dmName = listOf(self, peer).sorted().joinToString("__")
        val ft = FakeMsgTransport()
        ft.routes["channels"] = ok("""[${channelJson(ch, "", "D", dmName, "Bob")}]""")
        ft.routes["posts"] = HttpResult(200, emptyList(), postPageJson(ch, peer, "hello"))
        ft.statuses[peer] = "offline"
        server.enqueue(MockResponse.Builder().webSocketUpgrade(object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: okhttp3.Response) {
                serverWs.set(webSocket)
                webSocket.send("""{"seq":1,"event":"hello","data":{"connection_id":"11111111-2222-3333-4444-555555555555","server_version":"rustchat-0.6.2","protocol_version":"1.0"}}""")
            }
        }).build())
        server.start()
        try {
            val origin = canonicalServerOrigin(server.url("/").toString().trimEnd('/'), true)
            val st = makeState(origin, "keyWs", self, "test-jwt-secret-9f8e7d", ft); st.setForeground(true)
            st.startWorkspace(nsKey(origin, self), self, "alice")
            composeRule.setContent {
                MaterialTheme {
                    ChannelListScreen(
                        channels = st.channels, unreadByChannel = st.unreadByChannel, onSelect = { c -> st.openChannel(c) },
                        mentionsByChannel = st.mentionsByChannel, presenceByUser = st.presenceByUser, selfUserId = st.currentUserId,
                    )
                }
            }
            assertTrue("initial presence timeout", waitUntil(10_000) { st.presenceByUser[peer] == "offline" })
            val ws0 = serverWs.get()
            assertTrue("ws open timeout", ws0 != null || waitUntil(5_000) { serverWs.get() != null })
            serverWs.get()!!.send("""{"seq":2,"event":"status_change","data":{"user_id":"$peer","status":"away"}}""")
            assertTrue("away ws status timeout", waitUntil(10_000) { st.presenceByUser[peer] == "away" })
            composeRule.waitUntil(10_000) { composeRule.onAllNodesWithText("Away").fetchSemanticsNodes().isNotEmpty() }
            composeRule.onNodeWithTag("presence-$ch", useUnmergedTree = true).assertTextEquals("Away").assertContentDescriptionEquals("Presence: away")

            val ws = serverWs.get()!!
            ws.send("""{"seq":3,"event":"status_change","data":{"user_id":"$peer","status":"dnd"}}""")
            assertTrue("dnd status timeout", waitUntil(10_000) { st.presenceByUser[peer] == "dnd" })
            composeRule.waitUntil(10_000) { composeRule.onAllNodesWithText("Do not disturb").fetchSemanticsNodes().isNotEmpty() }
            composeRule.onNodeWithTag("presence-$ch", useUnmergedTree = true).assertTextEquals("Do not disturb").assertContentDescriptionEquals("Presence: dnd")

            ws.send("""{"seq":4,"event":"post_unread","data":{"channel_id":"$ch","post_id":"$postId","msg_count":5,"mention_count":2}}""")
            assertTrue("post_unread timeout", waitUntil(10_000) { st.mentionsByChannel[ch] == 2 && st.unreadByChannel[ch] == 5 })
            composeRule.onNodeWithTag("mention-$ch", useUnmergedTree = true).assertTextEquals("@2").assertContentDescriptionEquals("2 mentions")
            composeRule.onNodeWithTag("unread-$ch", useUnmergedTree = true).assertTextEquals("5").assertContentDescriptionEquals("5 unread messages")

            ws.send("""{"seq":5,"event":"channel_viewed","data":{"channel_id":"$ch"}}""")
            assertTrue("channel_viewed timeout", waitUntil(10_000) { st.mentionsByChannel[ch] == null && st.unreadByChannel[ch] == null })
            composeRule.waitUntil(10_000) { composeRule.onAllNodesWithTag("mention-$ch", useUnmergedTree = true).fetchSemanticsNodes().isEmpty() }
            composeRule.onNodeWithTag("mention-$ch", useUnmergedTree = true).assertDoesNotExist()
            assertTrue("initial HTTP status fetch expected", ft.statusBodies.isNotEmpty())
        } finally { server.close() }
    }

    @Test fun rootAppWiresBadgesPresenceTouchTargetsFontScaleAndLogout() {
        val self = id(); val peer = id(); val ch = id(); val dmId = id(); val team = id()
        val ft = FakeMsgTransport()
        val dmName = listOf(self, peer).sorted().joinToString("__")
        ft.routes["channels"] = ok("""[${channelJson(ch, team, "O", "town", "Town <script>alert(1)</script>\u0007")},${channelJson(dmId, "", "D", dmName, "Bob")}]""")
        ft.routes["posts"] = HttpResult(200, emptyList(), postPageJson(ch, peer, "hello @alice"))
        ft.routes["teamUnread"] = ok("""[{"team_id":"$team","msg_count":5,"mention_count":3}]""")
        ft.routes["members"] = ok("""[{"channel_id":"$ch","msg_count":5,"mention_count":3}]""")
        ft.statuses[peer] = "online"
        val st = makeState("http://127.0.0.1:1", "keyUI", self, "tok-ui", ft); st.setForeground(false); st.serverInput = "http://127.0.0.1:1"
        st.startWorkspace(nsKey("http://127.0.0.1:1", self), self, "alice")
        composeRule.setContent {
            val baseDensity = LocalDensity.current.density
            CompositionLocalProvider(LocalDensity provides Density(baseDensity, 1.5f)) {
                MaterialTheme { LiteRootApp(st) }
            }
        }
        composeRule.waitUntil(5_000) { composeRule.onAllNodesWithTag("channel-row-$ch").fetchSemanticsNodes().isNotEmpty() && st.presenceByUser[peer] == "online" }
        Thread.sleep(600); composeRule.waitForIdle()
        composeRule.onNodeWithTag("team-mentions-badge").assertIsDisplayed().assertTextEquals("@3").assertContentDescriptionEquals("3 mentions in teams")
        composeRule.onNodeWithTag("mention-$ch", useUnmergedTree = true).assertIsDisplayed().assertTextEquals("@3").assertContentDescriptionEquals("3 mentions")
        composeRule.onNodeWithTag("unread-$ch", useUnmergedTree = true).assertIsDisplayed().assertTextEquals("5").assertContentDescriptionEquals("5 unread messages")
        composeRule.onNodeWithTag("presence-$dmId", useUnmergedTree = true).assertIsDisplayed().assertTextEquals("Online").assertContentDescriptionEquals("Presence: online")
        composeRule.onNodeWithTag("channel-row-$ch").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        composeRule.onNodeWithTag("account-menu").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        composeRule.onNodeWithText("Town <script>alert(1)</script>").assertIsDisplayed()
        assertTrue(ft.posts.any { it.first.endsWith("/api/v4/users/status/ids") })

        st.presenceByUser = mapOf(peer to "away\u0007\u001b[31m")
        composeRule.onNodeWithTag("presence-$dmId", useUnmergedTree = true).assertTextEquals("away[31m").assertContentDescriptionEquals("Presence: away[31m")
        st.presenceByUser = mapOf(peer to "online")

        composeRule.onNodeWithTag("channel-row-$ch").performClick()
        composeRule.waitUntil(5_000) { composeRule.onAllNodesWithTag("message-list").fetchSemanticsNodes().isNotEmpty() && st.messages.isNotEmpty() }
        assertNull(st.mentionsByChannel[ch])
        composeRule.onNodeWithTag("mention-$ch", useUnmergedTree = true).assertDoesNotExist()
        composeRule.onNodeWithTag("sender-${st.messages.first().id}").assertIsDisplayed()
        composeRule.onNodeWithTag("back-button").assertHeightIsAtLeast(48.dp)
        composeRule.onNodeWithTag("back-button").performClick()
        composeRule.waitUntil(5_000) { composeRule.onAllNodesWithTag("channel-row-$dmId").fetchSemanticsNodes().isNotEmpty() }

        composeRule.onNodeWithTag("channel-row-$dmId").performClick()
        composeRule.waitUntil(5_000) { composeRule.onAllNodesWithTag("message-list").fetchSemanticsNodes().isNotEmpty() }
        composeRule.onNodeWithTag("header-presence").assertIsDisplayed().assertTextEquals("Online").assertContentDescriptionEquals("Presence: online")

        composeRule.onNodeWithTag("back-button").performClick()
        composeRule.waitUntil(5_000) { st.screen == "channels" }
        composeRule.onNodeWithTag("account-menu").performClick()
        composeRule.onNodeWithTag("logout-button").performClick()
        composeRule.waitUntil(10_000) { st.screen == "login" && composeRule.onAllNodesWithTag("server-input").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(st.presenceByUser.isEmpty()); assertTrue(st.mentionsByChannel.isEmpty()); assertEquals(0, st.teamMentionTotal)
        composeRule.onNodeWithTag("team-mentions-badge").assertDoesNotExist()
    }

    @Test fun noWebViewInPresenceScreens() {
        var found = false
        composeRule.setContent { MaterialTheme { ChannelListScreen(listOf(ChannelRecord(id(), "", "O", "", "town", "", "", 0L)), onSelect = {}, presenceByUser = mapOf("x" to "online")) } }
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            fun walk(v: android.view.View) { if (v.javaClass.name == "android.webkit.WebView") found = true; if (v is ViewGroup) for (i in 0 until v.childCount) walk(v.getChildAt(i)) }
            walk(composeRule.activity.window.decorView)
        }
        assertFalse(found)
    }
}
