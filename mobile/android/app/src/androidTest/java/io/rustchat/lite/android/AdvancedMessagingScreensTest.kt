package io.rustchat.lite.android

import android.graphics.Bitmap
import android.graphics.Color
import android.view.View
import android.view.ViewGroup
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.performClick
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.fileDownloadPath

@RunWith(AndroidJUnit4::class)
class AdvancedMessagingScreensTest {
    @get:Rule val composeRule = createAndroidComposeRule<androidx.activity.ComponentActivity>()

    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val userId = advId('a')
    private val userB = advId('b')
    private val teamId = advId('t')
    private val channelId = advId('c')
    private val tempRoots = mutableListOf<File>()
    private val controllers = mutableListOf<AdvancedMessagingController>()

    @After fun tearDown() {
        controllers.forEach { runCatching { it.close() } }
        tempRoots.forEach { it.deleteRecursively() }
    }

    private fun tinyPng(): ByteArray {
        val bmp = Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888)
        bmp.eraseColor(Color.RED)
        val out = ByteArrayOutputStream()
        bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
        bmp.recycle()
        return out.toByteArray()
    }

    private class Harness(
        root: File,
        val userId: String,
        val channelId: String,
        val teamId: String,
        val pngBytes: ByteArray,
    ) {
        val stub: StubAdvancedTransport
        val controller: AdvancedMessagingController
        var reactionItems = JSONArray()
        var threadRoot: JSONObject? = null
        var threadReplies: List<JSONObject> = emptyList()
        var threadFollowing = false
        var searchResult: HttpResult = HttpResult(200, emptyList(), """{"order":[],"posts":{}}""".toByteArray())
        var followedList: HttpResult = HttpResult(200, emptyList(), """{"threads":[],"total":0,"total_unread_threads":0,"total_unread_mentions":0}""".toByteArray())
        var pinnedResult: HttpResult = HttpResult(200, emptyList(), """{"order":[],"posts":{}}""".toByteArray())
        val infos = mutableMapOf<String, JSONObject>()
        val postObjects = mutableMapOf<String, JSONObject>()
        val uploadBodies = mutableListOf<JSONObject>()

        init {
            val cache = TempFileCache(root, "ui-harness")
            stub = StubAdvancedTransport(cache)
            stub.executeHandler = { method, path, body ->
                when {
                    path.startsWith("/api/v4/config/client") -> HttpResult(200, emptyList(), advCaps().toByteArray())
                    path == "/api/v4/reactions" && method == "POST" -> {
                        val b = JSONObject(String(body!!, Charsets.UTF_8))
                        val r = advReaction(b.getString("user_id"), b.getString("post_id"), b.getString("emoji_name"), channelId)
                        HttpResult(201, emptyList(), r.toByteArray())
                    }
                    path.startsWith("/api/v4/users/me/posts/") && method == "DELETE" ->
                        HttpResult(200, emptyList(), """{"status":"OK"}""".toByteArray())
                    path.startsWith("/api/v4/posts/") && path.endsWith("/reactions") ->
                        HttpResult(200, emptyList(), reactionItems.toString().toByteArray())
                    path.endsWith("/pin") || path.endsWith("/unpin") -> {
                        val parts = path.split("/")
                        val pid = parts[parts.size - 2]
                        postObjects[pid]?.put("is_pinned", path.endsWith("/pin"))
                        HttpResult(200, emptyList(), """{"status":"OK"}""".toByteArray())
                    }
                    path.matches(Regex("/api/v4/posts/[a-z0-9]{26}")) -> {
                        val pid = path.substringAfterLast('/')
                        HttpResult(200, emptyList(), postObjects[pid]!!.toString().toByteArray())
                    }
                    path.startsWith("/api/v4/posts/") && path.contains("/thread") ->
                        HttpResult(200, emptyList(), advThreadPage(threadRoot!!, threadReplies).toByteArray())
                    path.contains("/following") -> {
                        val tid = Regex("/threads/([^/]+)").find(path)!!.groupValues[1]
                        threadFollowing = method == "PUT"
                        HttpResult(200, emptyList(), advThread(tid, channelId, advId('b'), "followed", threadFollowing).toByteArray())
                    }
                    path.contains("/read/") -> {
                        val tid = Regex("/threads/([^/]+)").find(path)!!.groupValues[1]
                        HttpResult(200, emptyList(), advThread(tid, channelId, advId('b'), "followed", threadFollowing).toByteArray())
                    }
                    path.contains("/threads") -> followedList
                    path.contains("/posts/search") -> searchResult
                    path == "/api/v4/pinned-never" -> HttpResult(404, emptyList(), ByteArray(0))
                    path.contains("/pinned") -> pinnedResult
                    path.startsWith("/api/v4/files/") && path.endsWith("/info") -> {
                        val fid = path.split("/")[4]
                        HttpResult(200, emptyList(), infos[fid]!!.toString().toByteArray())
                    }
                    path.startsWith("/api/v4/files/") && (path.endsWith("/preview") || path.endsWith("/thumbnail")) ->
                        HttpResult(200, emptyList(), pngBytes)
                    path.startsWith("/api/v4/files/") ->
                        HttpResult(200, emptyList(), "downloaded bytes".toByteArray())
                    path == "/api/v4/users/me" && method == "GET" -> HttpResult(200, emptyList(), profileJson("all", "true", "default").toByteArray())
                    path == "/api/v4/users/me/patch" && method == "PUT" -> HttpResult(200, emptyList(), profileJson("mention", "true", "default").toByteArray())
                    path == "/api/v4/users/me/preferences" && method == "GET" -> HttpResult(200, emptyList(), "[]".toByteArray())
                    path == "/api/v4/users/me/preferences" && method == "PUT" -> HttpResult(200, emptyList(), """{"status":"OK"}""".toByteArray())
                    path == "/api/v4/users/me/status" && method == "GET" -> HttpResult(200, emptyList(), advUserStatus(userId, "online").toByteArray())
                    path == "/api/v4/users/me/status" && method == "PUT" -> {
                        val st = JSONObject(String(body!!, Charsets.UTF_8)).getString("status")
                        HttpResult(200, emptyList(), advUserStatus(userId, st).toByteArray())
                    }
                    else -> HttpResult(200, emptyList(), "{}".toByteArray())
                }
            }
            controller = AdvancedMessagingController(root, "http://127.0.0.1:1", { "ui-token" }, userId, true, stub)
            assertNotNull(controller.loadCapabilities())
        }

        fun profileJson(push: String, email: String, desktop: String) = JSONObject()
            .put("id", userId).put("username", "usera")
            .put("notify_props", JSONObject().put("push", push).put("email", email).put("desktop", desktop).put("custom", "keep")).toString()

        fun installThread(rootPost: JSONObject, replies: List<JSONObject>, openTeamId: String = teamId) {
            threadRoot = rootPost
            threadReplies = replies
            replies.forEach { postObjects[it.getString("id")] = JSONObject(it.toString()) }
            postObjects[rootPost.getString("id")] = JSONObject(rootPost.toString())
            controller.openThread(rootPost.getString("id"), openTeamId)
        }
    }

    private fun harness(): Harness {
        val root = File(context.cacheDir, "adv-ui-${UUID.randomUUID()}").also { tempRoots.add(it) }
        return Harness(root, userId, channelId, teamId, tinyPng()).also { controllers.add(it.controller) }
    }

    private fun hasWebView(): Boolean {
        var found = false
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            fun walk(v: View) {
                if (v.javaClass.name == "android.webkit.WebView") found = true
                if (v is ViewGroup) for (i in 0 until v.childCount) walk(v.getChildAt(i))
            }
            walk(composeRule.activity.window.decorView)
        }
        return found
    }

    private fun assertTouch(tag: String) {
        composeRule.onNodeWithTag(tag).assertIsDisplayed().assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
            .assert(SemanticsMatcher.keyIsDefined(androidx.compose.ui.semantics.SemanticsProperties.ContentDescription))
    }

    @Test fun dmThreadWithoutTeamHidesFollowAndMarkReadButtons() {
        val h = harness()
        val rootId = advId('d')
        val root = advPost(rootId, channelId, userB, message = "dm root message")
        h.installThread(root, emptyList(), openTeamId = "")
        composeRule.setContent {
            MaterialTheme {
                AdvancedPanelScreen("thread", h.controller, "", channelId, onBack = {}, onOpenThread = { _, _ -> })
            }
        }
        composeRule.onNodeWithText("dm root message").assertIsDisplayed()
        composeRule.onAllNodesWithTag("advanced-follow-toggle").assertCountEquals(0)
        composeRule.onAllNodesWithTag("advanced-mark-read").assertCountEquals(0)
    }

    @Test fun threadScreenHostileMarkupPlainTextReactionsPinFollowAndLabels() {
        val h = harness()
        val rootId = advId('r'); val replyId = advId('s')
        val root = advPost(rootId, channelId, userB, message = "<script>window.alert(1)</script>")
        val reply = advPost(replyId, channelId, userId, rootId, "[click](javascript:alert(1)) **bold**")
        h.installThread(root, listOf(reply))
        var lastOpenThread: Pair<String, String>? = null
        composeRule.setContent {
            MaterialTheme {
                AdvancedPanelScreen("thread", h.controller, teamId, channelId, onBack = {}, onOpenThread = { id, t -> lastOpenThread = id to t })
            }
        }
        composeRule.onNodeWithText("<script>window.alert(1)</script>").assertIsDisplayed()
        composeRule.onNodeWithText("[click](javascript:alert(1)) **bold**").assertIsDisplayed()
        assertFalse(hasWebView())

        assertTouch("advanced-back")
        composeRule.onNodeWithContentDescription("Back from advanced messaging").assertIsDisplayed()
        assertTouch("advanced-follow-toggle")
        composeRule.onNodeWithContentDescription("Follow thread").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-follow-toggle").performClick()
        composeRule.waitUntil(5_000) { h.controller.activeThreadFollowing }
        composeRule.onNodeWithContentDescription("Unfollow thread").assertIsDisplayed()

        assertTouch("advanced-mark-read")
        composeRule.onNodeWithTag("advanced-mark-read").performClick()
        composeRule.onNodeWithTag("advanced-mark-read").assertIsEnabled()

        composeRule.onNodeWithTag("actions-$replyId").performClick()
        val replyOpenTag = "advanced-thread-open-$replyId"
        composeRule.onNodeWithTag(replyOpenTag).assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        assertEquals(rootId to teamId, lastOpenThread)

        composeRule.onNodeWithTag("actions-$replyId").performClick()
        val reactToggle = "advanced-react-toggle-$replyId"
        composeRule.onNodeWithTag(reactToggle).assertHeightIsAtLeast(48.dp).performClick()
        composeRule.onNodeWithTag("advanced-pick-thumbsup-$replyId").assertIsDisplayed()
        assertTouch("advanced-pick-thumbsup-$replyId")
        composeRule.onNodeWithTag("advanced-pick-thumbsup-$replyId").performClick()
        composeRule.waitUntil(5_000) { h.controller.reactionsByPost[replyId]?.isNotEmpty() == true }
        composeRule.onNodeWithText("👍 1").assertIsDisplayed()
        composeRule.onNodeWithContentDescription("Toggle reaction thumbsup, 1 reactions, you reacted").assertIsDisplayed()
        // Unreact via chip -> DELETE path and chip disappears.
        composeRule.onNodeWithTag("advanced-reaction-chip-$replyId-thumbsup").performClick()
        composeRule.waitUntil(5_000) { h.controller.reactionsByPost[replyId].isNullOrEmpty() }
        composeRule.onNodeWithText("👍 1").assertDoesNotExist()

        composeRule.onNodeWithTag("actions-$replyId").performClick()
        composeRule.onNodeWithTag("advanced-pin-$replyId").assertIsDisplayed().performClick()
        composeRule.waitUntil(5_000) { h.controller.activeThreadReplies.firstOrNull { it.id == replyId }?.isPinned == true }
        composeRule.onNodeWithTag("actions-$replyId").performClick()
        composeRule.onNodeWithContentDescription("Unpin post").assertIsDisplayed()
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)

        composeRule.onNodeWithTag("advanced-reply-input").assertHeightIsAtLeast(48.dp)
        composeRule.onNodeWithContentDescription("Thread reply input").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-reply-send").assertHeightIsAtLeast(48.dp)
        h.controller.updateReplyDraft("<b>typed markup</b>")
        composeRule.onNodeWithTag("advanced-reply-input").assertIsDisplayed()
        assertFalse(hasWebView())
    }

    @Test fun searchUnsupportedAndOperatorHintAndFontScale15() {
        val h = harness()
        h.searchResult = HttpResult(501, listOf("x-mm-compat" to "unsupported"), "{}".toByteArray())
        assertNull(h.controller.searchTeam(teamId, "needle", 0, 5))
        assertTrue(h.controller.searchUnsupported)
        val mode = mutableStateOf("search")
        val baseDensity = composeRule.activity.resources.displayMetrics.density
        var opened: String? = null
        composeRule.setContent {
            CompositionLocalProvider(LocalDensity provides Density(baseDensity, 1.5f)) {
                MaterialTheme {
                    AdvancedPanelScreen(mode.value, h.controller, teamId, channelId, {}, { id, _ -> opened = id })
                }
            }
        }
        composeRule.onNodeWithTag("advanced-search-unsupported").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-search-submit").assertIsNotEnabled().assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        composeRule.onNodeWithTag("advanced-search-input").assertIsNotEnabled().assertHeightIsAtLeast(48.dp)
        composeRule.onNodeWithText("Plain case-insensitive substring search only; operators like in: or from: are matched as literal text.").assertIsDisplayed()
        assertTouch("advanced-back")

        // Followed threads hostile plain text at font scale 1.5f.
        val tid = advId('u')
        h.followedList = HttpResult(200, emptyList(), JSONObject().put("threads", JSONArray().put(advThreadJsonObj(tid, "<b>raw</b> [x](javascript:1)")))
            .put("total", 1L).put("total_unread_threads", 0L).put("total_unread_mentions", 0L).toString().toByteArray())
        mode.value = "threads"
        composeRule.waitUntil(5_000) { h.controller.followedThreads.isNotEmpty() }
        composeRule.onNodeWithText("<b>raw</b> [x](javascript:1)").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-open-followed-$tid").performScrollTo().assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        assertEquals(tid, opened)
        assertTouch("advanced-back")
        assertFalse(hasWebView())
    }

    private fun advThreadJsonObj(tid: String, message: String) =
        JSONObject(advThread(tid, channelId, userB, message, false))

    @Test fun notificationSettingsFontScale15StatusPushAndProfileProps() {
        val h = harness()
        composeRule.setContent {
            val baseDensity = composeRule.activity.resources.displayMetrics.density
            CompositionLocalProvider(LocalDensity provides Density(baseDensity, 1.5f)) {
                MaterialTheme {
                    AdvancedPanelScreen("notifications", h.controller, teamId, channelId, {}, { _, _ -> })
                }
            }
        }
        composeRule.waitUntil(5_000) { h.controller.currentStatus == "online" }
        assertTouch("advanced-status-away")
        composeRule.onNodeWithText("Away").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-status-away").performClick()
        composeRule.waitUntil(5_000) { h.controller.currentStatus == "away" }
        composeRule.onNodeWithTag("advanced-status-away").assertIsSelected()

        composeRule.onNodeWithTag("advanced-push-mention").performScrollTo().assertHeightIsAtLeast(48.dp).performClick()
        composeRule.waitUntil(5_000) { h.controller.pushPreference == "mention" }
        composeRule.onNodeWithTag("advanced-profile-push-mention").performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
        composeRule.waitUntil(5_000) { h.controller.notificationError == null }
        composeRule.onNodeWithTag("advanced-profile-email-false").performScrollTo().assertHeightIsAtLeast(48.dp)
        composeRule.onNodeWithTag("advanced-profile-desktop-mention").performScrollTo().assertHeightIsAtLeast(48.dp)
        assertFalse(hasWebView())
    }

    @Test fun filePoliciesPreviewsDownloadsAndOpenDocumentUploadSelectionAndCancel() {
        val h = harness()
        val pdfId = advId('p'); val txtId = advId('q'); val pngId = advId('w')
        h.infos[pdfId] = JSONObject(advFileInfo(pdfId, userB, channelId, "<script>doc</script>.pdf", "pdf", "application/pdf", 12L))
        h.infos[txtId] = JSONObject(advFileInfo(txtId, userB, channelId, "notes.txt", "txt", "text/plain", 10L))
        h.infos[pngId] = JSONObject(advFileInfo(pngId, userB, channelId, "pixel.png", "png", "image/png", h.pngBytes.size.toLong(), 4L, 4L, true))
        val fBody = h.infos[pdfId]!!.toString()
        // Download handler writes bounded file into account temp cache.
        val pdfFile = File(h.controller.tempDirectory, "downloaded-$pdfId.pdf")
        h.stub.downloadHandler = { fid, holder ->
            holder.progress(5L, 10L)
            pdfFile.parentFile?.mkdirs(); pdfFile.writeBytes("downloaded bytes".toByteArray())
            holder.progress(16L, 16L)
            DownloadedTempFile(pdfFile, 16L)
        }

        val validBytes = "hello upload".toByteArray()
        val goodItem = h.controller.stageAttachment("upload-me.txt", validBytes.size.toLong()) { java.io.ByteArrayInputStream(validBytes) }
        val badItem = h.controller.stageAttachment("evil.svg", 100L) { java.io.ByteArrayInputStream(ByteArray(100)) }
        val goodFileId = advId('z')
        h.stub.uploadedResponse = HttpResult(201, emptyList(), JSONObject().put("file_infos", JSONArray().put(JSONObject(advFileInfo(goodFileId, userId, channelId, "upload-me.txt", "txt", "text/plain", validBytes.size.toLong())))).put("client_ids", JSONArray()).toString().toByteArray())

        // Slow gate so Cancel remains clickable in Compose while upload is in-flight.
        h.stub.uploadCalledLatch = CountDownLatch(1)
        h.stub.uploadGate = CountDownLatch(1)

        composeRule.setContent {
            MaterialTheme {
                Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
                    AdvancedMessageActions(h.controller, advId('m'), "", listOf(pdfId, txtId, pngId), teamId, false, onOpenThread = { _, _ -> })
                    AttachmentComposerControls(h.controller, channelId)
                }
            }
        }
        composeRule.waitUntil(5_000) { h.controller.fileInfosById.size >= 3 }
        composeRule.onNodeWithTag("advanced-policy-$pdfId").assertIsDisplayed().performScrollTo()
        composeRule.onNodeWithText("Download to view this file.").assertIsDisplayed()
        composeRule.onNodeWithText("Download to read this text.").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-preview-$pdfId").assertDoesNotExist()
        composeRule.onNodeWithTag("advanced-preview-$txtId").assertDoesNotExist()
        composeRule.waitUntil(5_000) { h.controller.downloadsByFileId[pngId]?.previewBitmap != null }
        composeRule.onNodeWithTag("advanced-preview-$pngId").performScrollTo().assertIsDisplayed()
        composeRule.onNodeWithContentDescription("Image preview of pixel.png").assertIsDisplayed()
        assertFalse(hasWebView())

        assertTouch("advanced-download-$pdfId")
        composeRule.onNodeWithTag("advanced-download-$pdfId").performClick()
        composeRule.waitUntil(5_000) { h.controller.downloadsByFileId[pdfId]?.file != null }
        composeRule.onNodeWithTag("advanced-downloaded-$pdfId").assertIsDisplayed()

        // Selected file name/size visible before upload; invalid SVG has error and no upload action.
        composeRule.onNodeWithTag("advanced-attachment-name-$goodItem").performScrollTo().assertIsDisplayed()
        composeRule.onNodeWithText("upload-me.txt · ${validBytes.size} B").assertIsDisplayed()
        assertTouch("advanced-attach-button")
        composeRule.onNodeWithContentDescription("Select document or image attachment").assertIsDisplayed()
        composeRule.onNodeWithTag("advanced-upload-start-$badItem").assertDoesNotExist()
        assertTouch("advanced-upload-remove-$badItem")

        composeRule.onNodeWithTag("advanced-upload-start-$goodItem").performScrollTo().performClick()
        assertTrue(h.stub.uploadCalledLatch!!.await(3, TimeUnit.SECONDS))
        composeRule.waitUntil(5_000) { h.controller.attachments.firstOrNull { it.id == goodItem }?.uploading == true }
        assertTouch("advanced-upload-cancel-$goodItem")
        composeRule.onNodeWithTag("advanced-upload-cancel-$goodItem").performClick()
        h.stub.uploadGate!!.countDown()
        Thread.sleep(300)
        assertNull(h.controller.attachments.firstOrNull { it.id == goodItem }?.fileId)
        assertTrue(h.controller.readyAttachmentIds.isEmpty())
        assertTrue(h.controller.attachments.first { it.id == goodItem }.cancelled)
        composeRule.onNodeWithText("Upload cancelled.").assertIsDisplayed()

        composeRule.onNodeWithTag("advanced-upload-progress-$goodItem").assertDoesNotExist()
        composeRule.onNodeWithTag("advanced-upload-start-$goodItem").performScrollTo().assertIsEnabled()
        // Also verify real upload response populates ready chip.
        val item2 = h.controller.stageAttachment("second.txt", validBytes.size.toLong()) { java.io.ByteArrayInputStream(validBytes) }
        h.stub.uploadGate = null
        composeRule.onNodeWithTag("advanced-upload-start-$item2").performScrollTo().performClick()
        composeRule.waitUntil(5_000) { h.controller.readyAttachmentIds.contains(goodFileId) || h.controller.attachments.firstOrNull { it.id == item2 }?.error != null }
        assertTrue("ready=${h.controller.readyAttachmentIds} item=${h.controller.attachments.firstOrNull { it.id == item2 }}", h.controller.readyAttachmentIds.contains(goodFileId))
        composeRule.onNodeWithTag("advanced-uploaded-chip-$item2").assertIsDisplayed()
        assertFalse(fileDownloadPath(pdfId).contains("token"))
    }
}
