package io.rustchat.lite.android

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertContentDescriptionEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import mockwebserver3.Dispatcher
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import mockwebserver3.RecordedRequest
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.ChannelRecord
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.normalizeId

@RunWith(AndroidJUnit4::class)
class CombinedG2G3UiTest {
    @get:Rule val composeRule = createAndroidComposeRule<androidx.activity.ComponentActivity>()
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val createdStates = mutableListOf<LiteAppState>()
    private val servers = mutableListOf<MockWebServer>()

    private fun id() = normalizeId(UUID.randomUUID().toString())

    @After fun tearDown() {
        createdStates.forEach { runCatching { it.close() } }; createdStates.clear()
        servers.forEach { runCatching { it.close() } }; servers.clear()
        runCatching { SecureSessionStore(context).clearAll() }
    }

    private class CombinedFakeMsgTransport : MessagingTransport {
        val routes = ConcurrentHashMap<String, HttpResult>()
        val posts = java.util.Collections.synchronizedList(mutableListOf<Pair<String, String>>())
        val statuses = ConcurrentHashMap<String, String>()
        private fun ok(body: String) = HttpResult(200, emptyList(), body.toByteArray())
        override fun get(url: String, token: String?): HttpResult {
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
                val ids = JSONObject(String(body)).getJSONArray("user_ids")
                val out = org.json.JSONArray()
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

    private fun channelJson(cid: String, team: String, type: String, name: String, display: String) =
        JSONObject().put("id", cid).put("team_id", team).put("type", type).put("display_name", display)
            .put("name", name).put("header", "").put("purpose", "").put("last_post_at", 1L).toString()

    private fun nsKey(origin: String, uid: String) = "lite:v1:${canonicalServerOrigin(origin, true)}|$uid"

    private fun startAdvServer(fileId: String, fileInfoJson: String): Pair<MockWebServer, String> {
        val server = MockWebServer()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.url.encodedPath
                val body = when {
                    path == "/api/v4/config/client" -> advCaps()
                    path.endsWith("/reactions") -> "[]"
                    path == "/api/v4/files/$fileId/info" -> fileInfoJson
                    else -> "{}"
                }
                return MockResponse.Builder().code(200).addHeader("Content-Type", "application/json").body(body).build()
            }
        }
        server.start()
        servers.add(server)
        return server to canonicalServerOrigin(server.url("/").toString().trimEnd('/'), true)
    }

    private fun makeState(origin: String, key: String, uid: String, token: String, ft: MessagingTransport): LiteAppState {
        val store = SecureSessionStore(context); store.save(StoredSession(nsKey(origin, uid), origin, uid, token))
        val machine = uniffi.rustchat_lite_ffi.FfiSessionMachine()
        val fakeAuthHttp = object : AuthTransport {
            override fun post(u: String, t: String?, b: ByteArray, m: Int) = HttpResult(200, emptyList(), "{}".toByteArray())
            override fun get(u: String, t: String?, m: Int) = HttpResult(200, emptyList(), """{"id":"$uid","username":"userA"}""".toByteArray())
        }
        val auth = AuthSessionController(context, machine = machine, store = store, http = fakeAuthHttp, allowInsecureLocal = true)
        return LiteAppState(context, machine = machine, store = store, auth = auth, allowInsecureLocal = true, msgTransport = ft)
            .also { createdStates.add(it) }
    }

    private fun assertSingle(tag: String) {
        composeRule.waitUntil(20_000) { composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().size == 1 }
        assertEquals("duplicate tag $tag", 1, composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().size)
        val node = composeRule.onNodeWithTag(tag, useUnmergedTree = true)
        try {
            node.assertIsDisplayed()
        } catch (e: AssertionError) {
            val n = node.fetchSemanticsNode()
            throw AssertionError("tag $tag not displayed bounds=${n.boundsInRoot} root=${composeRule.onRoot().fetchSemanticsNode().boundsInRoot}", e)
        }
    }

    @Test fun channelListRendersPresenceMentionBadgesAndAdvancedNavThenLogoutClearsBoth() {
        val self = id(); val peer = id(); val ch = id(); val dmId = id(); val team = id()
        val dmName = listOf(self, peer).sorted().joinToString("__")
        val fileId = id()
        val (_, origin) = startAdvServer(fileId, advFileInfo(fileId, peer, ch, "doc.pdf", "pdf", "application/pdf", 12L))
        val ft = CombinedFakeMsgTransport()
        ft.routes["channels"] = HttpResult(200, emptyList(), """[${channelJson(ch, team, "O", "town", "Town Square")},${channelJson(dmId, "", "D", dmName, "Bob")}]""".toByteArray())
        ft.routes["teamUnread"] = HttpResult(200, emptyList(), """[{"team_id":"$team","msg_count":5,"mention_count":3}]""".toByteArray())
        ft.routes["members"] = HttpResult(200, emptyList(), """[{"channel_id":"$ch","msg_count":5,"mention_count":3}]""".toByteArray())
        ft.statuses[peer] = "online"
        val st = makeState(origin, "combKey1", self, "tok-comb-1", ft)
        st.setForeground(false)
        st.startWorkspace(nsKey(origin, self), self, "alice")

        composeRule.setContent { MaterialTheme { LiteRootApp(st) } }
        composeRule.waitUntil(20_000) {
            composeRule.onAllNodesWithTag("mention-$ch", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() &&
                composeRule.onAllNodesWithTag("nav-threads").fetchSemanticsNodes().isNotEmpty()
        }
        composeRule.waitForIdle()

        listOf("team-mentions-badge", "mention-$ch", "unread-$ch", "presence-$dmId", "channel-row-$ch", "nav-threads", "nav-search", "account-menu")
            .forEach { assertSingle(it) }
        composeRule.onNodeWithTag("team-mentions-badge").assertTextEquals("@3")
        composeRule.onNodeWithTag("mention-$ch", useUnmergedTree = true).assertTextEquals("@3").assertContentDescriptionEquals("3 mentions")
        composeRule.onNodeWithTag("unread-$ch", useUnmergedTree = true).assertTextEquals("5").assertContentDescriptionEquals("5 unread messages")
        composeRule.onNodeWithTag("presence-$dmId", useUnmergedTree = true).assertTextEquals("Online").assertContentDescriptionEquals("Presence: online")

        composeRule.waitForIdle()
        composeRule.onNodeWithTag("account-menu").performClick()
        composeRule.onNodeWithTag("logout-button").assertIsDisplayed().performClick()
        composeRule.waitUntil(20_000) { st.screen == "login" && composeRule.onAllNodesWithTag("server-input").fetchSemanticsNodes().isNotEmpty() }
        composeRule.onNodeWithTag("server-input").assertIsDisplayed()
        assertTrue(st.presenceByUser.isEmpty() && st.mentionsByChannel.isEmpty() && st.unreadByChannel.isEmpty())
        assertEquals(0, st.teamMentionTotal); assertEquals(null, st.advanced); assertEquals(null, st.activeChannelId)
        for (tag in listOf("team-mentions-badge", "mention-$ch", "presence-$dmId", "nav-threads", "nav-search")) {
            assertTrue("expected $tag gone after logout", composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isEmpty())
        }
    }

    @Test fun messageScreenRendersSenderPresenceAndAdvancedControlsThenBackClearsActiveChannel() {
        val self = id(); val peer = id(); val ch = id(); val team = id()
        val postId = id(); val fileId = id()
        val (_, origin) = startAdvServer(fileId, advFileInfo(fileId, peer, ch, "notes.pdf", "pdf", "application/pdf", 12L))
        val ft = CombinedFakeMsgTransport()
        ft.routes["channels"] = HttpResult(200, emptyList(), """[${channelJson(ch, team, "O", "town", "Town Square")}]""".toByteArray())
        ft.routes["posts"] = HttpResult(200, emptyList(), advPostPage(listOf(advPost(postId, ch, peer, message = "hello @alice", files = listOf(fileId)))).toByteArray())
        ft.routes["teamUnread"] = HttpResult(200, emptyList(), """[{"team_id":"$team","msg_count":5,"mention_count":3}]""".toByteArray())
        ft.routes["members"] = HttpResult(200, emptyList(), """[{"channel_id":"$ch","msg_count":5,"mention_count":3}]""".toByteArray())
        ft.statuses[peer] = "online"
        val st = makeState(origin, "combKey2", self, "tok-comb-2", ft)
        st.setForeground(false)
        st.startWorkspace(nsKey(origin, self), self, "alice")

        composeRule.setContent { MaterialTheme { LiteRootApp(st) } }
        composeRule.waitUntil(20_000) { composeRule.onAllNodesWithTag("channel-row-$ch").fetchSemanticsNodes().isNotEmpty() }
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("channel-row-$ch").assertIsDisplayed().performClick()
        composeRule.waitUntil(20_000) { st.screen == "messages" && composeRule.onAllNodesWithTag("actions-$postId").fetchSemanticsNodes().isNotEmpty() }
        composeRule.waitForIdle()

        for (tag in listOf("sender-$postId", "actions-$postId", "advanced-download-$fileId", "advanced-attach-button", "account-menu", "composer-input", "send-button", "back-button")) {
            assertSingle(tag)
        }
        composeRule.onNodeWithTag("actions-$postId").performClick()
        for (tag in listOf("advanced-thread-open-$postId", "advanced-react-toggle-$postId", "advanced-pin-$postId")) assertSingle(tag)
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
        composeRule.onNodeWithTag("account-menu").performClick()
        assertSingle("nav-pinned")
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("back-button").assertIsDisplayed().performClick()
        composeRule.waitUntil(20_000) { st.screen == "channels" && st.activeChannelId == null && composeRule.onAllNodesWithTag("channel-row-$ch").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(null, st.activeChannelId); assertEquals(null, st.activeDmPeerId)
        assertSingle("channel-row-$ch"); assertSingle("nav-threads")
    }
}
