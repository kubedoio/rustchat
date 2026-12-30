package io.rustchat.lite.android

import android.graphics.Bitmap
import android.graphics.Color
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.util.UUID
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Assume
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.authPasswordLoginBody
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import uniffi.rustchat_lite_ffi.FileInfoRecord
import uniffi.rustchat_lite_ffi.fileInfoPath
import uniffi.rustchat_lite_ffi.filePreviewPolicy
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.parseChannel
import uniffi.rustchat_lite_ffi.parseFileInfo
import uniffi.rustchat_lite_ffi.parseFileUploadResponse
import uniffi.rustchat_lite_ffi.parsePost
import uniffi.rustchat_lite_ffi.parseReaction
import uniffi.rustchat_lite_ffi.parseStatusOk
import uniffi.rustchat_lite_ffi.parseUser
import uniffi.rustchat_lite_ffi.parseUserStatus
import uniffi.rustchat_lite_ffi.previewDecodePlan
import uniffi.rustchat_lite_ffi.profilePatchPath

@RunWith(AndroidJUnit4::class)
class LiveAdvancedMessagingBackendTest {
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val http = BoundedHttpClient()
    private val cacheRoot = File(context.cacheDir, "live-579-cache")
    private val controllers = mutableListOf<AdvancedMessagingController>()
    private val transports = mutableListOf<AdvancedMessagingTransport>()
    private val sessions = mutableListOf<Pair<String, String>>()
    private val cleanupPosts = mutableListOf<Pair<String, String>>()
    private var baseUrl = ""

    @After fun tearDown() {
        controllers.forEach { runCatching { it.close() } }
        controllers.clear(); transports.clear()
        if (baseUrl.isNotEmpty()) {
            for ((tok, pid) in cleanupPosts.asReversed()) runCatching { http.delete("$baseUrl/api/v4/posts/$pid", tok, 65_536) }
            for ((tok, _) in sessions.distinctBy { it.first }) runCatching { http.postJson("$baseUrl/api/v4/users/logout", tok, ByteArray(0), 65_536) }
        }
        cleanupPosts.clear(); sessions.clear()
        cacheRoot.deleteRecursively()
        runCatching { SecureSessionStore(context).clearAll() }
    }

    private fun BoundedHttpClient.delete(url: String, token: String, maxBytes: Int): HttpResult {
        val req = okhttp3.Request.Builder().url(url).header("Authorization", "Bearer $token").delete().build()
        return execute(req, maxBytes)
    }

    private fun arg(name: String) = InstrumentationRegistry.getArguments().getString(name).orEmpty()

    private fun liveBase(): String {
        val required = listOf("LITE_LIVE_BASE_URL", "LITE_LIVE_USER_A", "LITE_LIVE_PASS_A", "LITE_LIVE_USER_B", "LITE_LIVE_PASS_B", "LITE_PUBLIC_CHANNEL_ID", "LITE_TEAM_ID")
        Assume.assumeTrue("live fixture args absent", required.all { arg(it).isNotBlank() })
        baseUrl = canonicalServerOrigin(arg("LITE_LIVE_BASE_URL"), true)
        return baseUrl
    }

    private class Login(val mmId: String, val canonicalId: String, val token: String)

    private fun login(base: String, user: String, pass: String): Login {
        val res = http.postJson("$base/api/v4/users/login", null, authPasswordLoginBody(user, pass), 65_536)
        assertEquals("login failed status=${res.status}", 200, res.status)
        val tok = res.header("Token") ?: throw AssertionError("missing Token header")
        val id = parseUser(res.body).id
        sessions.add(tok to id)
        return Login(id, normalizeId(id), tok)
    }

    private fun mustOk(res: HttpResult, label: String): HttpResult {
        assertTrue("$label expected 2xx got ${res.status}", res.status in 200..299)
        return res
    }

    private fun createPost(base: String, tok: String, channel: String, text: String, root: String = "", files: List<String> = emptyList()): uniffi.rustchat_lite_ffi.PostRecord {
        val body = JSONObject().put("channel_id", channel).put("message", text).put("client_msg_id", UUID.randomUUID().toString())
        if (root.isNotEmpty()) body.put("root_id", root)
        if (files.isNotEmpty()) body.put("file_ids", JSONArray(files))
        val p = parsePost(mustOk(http.postJson("$base/api/v4/posts", tok, body.toString().toByteArray(), 2 * 1024 * 1024), "createPost").body)
        cleanupPosts.add(tok to p.id)
        return p
    }

    private fun createPrivateChannel(base: String, tok: String, teamId: String, prefix: String): uniffi.rustchat_lite_ffi.ChannelRecord {
        val name = "$prefix-${UUID.randomUUID().toString().replace("-", "").take(10)}".lowercase()
        val body = JSONObject().put("team_id", teamId).put("name", name).put("display_name", name).put("type", "P")
        val res = mustOk(http.postJson("$base/api/v4/channels", tok, body.toString().toByteArray(), 128 * 1024), "createPrivateChannel")
        return parseChannel(res.body)
    }

    private fun transport(base: String, token: String, accountTag: String): AdvancedMessagingTransport =
        AdvancedMessagingTransport(base, { token }, allowInsecureLocal = true, cacheRoot = cacheRoot, accountKey = "$accountTag-${UUID.randomUUID()}").also { transports.add(it) }

    private fun controller(base: String, token: String, canonicalSelfId: String): AdvancedMessagingController =
        AdvancedMessagingController(
            cacheRoot, base, { token }, canonicalSelfId, true,
            transport(base, token, "ctrl"),
        ).also { controllers.add(it) }

    private fun pngBytes(): ByteArray {
        val bmp = Bitmap.createBitmap(32, 32, Bitmap.Config.ARGB_8888)
        bmp.eraseColor(Color.rgb(20, 120, 200))
        val out = ByteArrayOutputStream()
        assertTrue(bmp.compress(Bitmap.CompressFormat.PNG, 100, out))
        bmp.recycle()
        return out.toByteArray()
    }

    private fun profileJson(base: String, tok: String): JSONObject =
        JSONObject(mustOk(http.get("$base/api/v4/users/me", tok, 512 * 1024), "get me").body.toString(Charsets.UTF_8))

    private fun pushPref(base: String, tok: String): String {
        val arr = JSONArray(mustOk(http.get("$base/api/v4/users/me/preferences", tok, 512 * 1024), "get prefs").body.toString(Charsets.UTF_8))
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            if (o.optString("category") == "notifications" && o.optString("name") == "push") return o.optString("value")
        }
        return "all"
    }

    @Test fun liveThreadReplyPaginationFollowMarkReadAndUnfollow() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val b = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val team = normalizeId(arg("LITE_TEAM_ID")); val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        val marker = "thr579-${UUID.randomUUID().toString().take(8)}"
        val root = createPost(base, b.token, pub, "$marker root")
        val ca = controller(base, a.token, a.canonicalId)
        assertNotNull(ca.openThread(root.id, team))
        val reply1Text = "$marker reply-one-${UUID.randomUUID().toString().take(4)}"
        ca.updateReplyDraft(reply1Text)
        val reply1 = ca.replyToActiveThread()
        assertNotNull("reply via thread path failed: ${ca.replyError}", reply1)
        assertEquals(root.id, reply1!!.rootId)
        assertEquals(reply1Text, reply1.message)
        assertTrue(ca.activeThreadReplies.any { it.id == reply1.id })
        assertEquals("", ca.replyDraft)

        val extra1 = createPost(base, b.token, pub, "$marker reply-two", root.id)
        val extra2 = createPost(base, b.token, pub, "$marker reply-three", root.id)
        val reader = controller(base, a.token, a.canonicalId)
        val firstPage = reader.openThread(root.id, team, limit = 2L)
        assertNotNull(firstPage)
        assertEquals(root.id, reader.activeThreadRoot?.id)
        assertTrue("expected nextCursor with 3 replies and limit 2, got ${reader.activeThreadNextCursor}", reader.activeThreadNextCursor != null)
        val page1Ids = reader.activeThreadReplies.map { it.id }.toSet()
        reader.loadMoreThreadReplies(limit = 2L)
        val allReplies = reader.activeThreadReplies.map { it.id }
        assertEquals("thread replies deduped across cursor pages", allReplies.toSet().size, allReplies.size)
        assertTrue(page1Ids.isNotEmpty())
        assertEquals(3, allReplies.size)
        assertTrue(setOf(reply1.id, extra1.id, extra2.id).all { it in allReplies })
        assertTrue(allReplies.none { it == root.id })

        val followed = reader.setThreadFollowing(root.id, team, true)
        assertNotNull(followed)
        assertEquals(true, reader.activeThreadFollowing)
        val list = reader.loadFollowedThreads(team, 0L, 25L, false)
        assertNotNull("followedThreads failed: ${reader.threadError}", list)
        assertTrue(list!!.threads.any { it.id == root.id })
        assertTrue(reader.followedThreads.any { it.id == root.id })
        val marked = reader.markThreadRead(root.id, team, System.currentTimeMillis())
        assertNotNull("markThreadRead failed: ${reader.threadError}", marked)
        assertEquals(root.id, marked!!.id)
        val unfollowed = reader.setThreadFollowing(root.id, team, false)
        assertNotNull(unfollowed)
        assertEquals(false, unfollowed!!.isFollowing)
        reader.loadFollowedThreads(team, 0L, 25L, false)
        assertTrue(reader.followedThreads.none { it.id == root.id && it.isFollowing })
        println("LIVE_579_THREADS replies=${allReplies.size} cursor_paging=ok follow=ok mark_read=ok unfollow=ok")
    }

    @Test fun liveTeamSearchPagingAndPrivateContentAndAccessExclusion() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val b = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val team = normalizeId(arg("LITE_TEAM_ID")); val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        val term = "qtag" + UUID.randomUUID().toString().replace("-", "").take(10)
        val seeded = (0 until 8).map { i ->
            val p = createPost(base, b.token, pub, "$term needle-$i")
            Thread.sleep(18)
            p
        }
        val ca = controller(base, a.token, a.canonicalId)
        assertTrue(ca.canSearch())
        val p0 = ca.searchTeam(team, term, 0L, 5L)
        assertNotNull("search page0 failed: ${ca.searchError}", p0)
        assertEquals(5, p0!!.order.size)
        assertTrue(p0.hasMore)
        val p1 = ca.searchTeam(team, term, 1L, 5L)
        assertNotNull("search page1 failed: ${ca.searchError}", p1)
        val ids0 = p0.posts.map { it.id }.toSet()
        val ids1 = p1!!.posts.map { it.id }.toSet()
        assertTrue("page0 and page1 overlapped", ids0.intersect(ids1).isEmpty())
        val seededIds = seeded.map { it.id }.toSet()
        assertTrue("8 seeded posts must be unioned across pages, got ${(ids0 + ids1).size}", seededIds.all { it in (ids0 + ids1) })
        assertEquals(8, ca.searchResults.map { it.id }.distinct().size)

        val priv = createPrivateChannel(base, b.token, team, "priv579")
        assertEquals("P", priv.channelType)
        val secretMarker = "secrettag" + UUID.randomUUID().toString().replace("-", "").take(10)
        val tTransportB = transport(base, b.token, "bfile")
        val bSecretBytes = "secret private file body".toByteArray()
        val upResB = tTransportB.uploadFile(priv.id, UploadStreamSource("secret-priv.txt", bSecretBytes.size.toLong()) { ByteArrayInputStream(bSecretBytes) })
        assertEquals(201, upResB.status)
        val secretFile = parseFileUploadResponse(upResB.body).fileInfos.first()
        val secretPost = createPost(base, b.token, priv.id, "$secretMarker private secret", files = listOf(secretFile.id))

        assertNotNull(ca.searchTeam(team, secretMarker, 0L, 20L))
        assertTrue("private post leaked into A search", ca.searchResults.none { it.id == secretPost.id || it.message.contains(secretMarker) })

        // Seed visible state on A before forbidden attempts so unchanged state is observable.
        ca.loadCapabilities()
        assertNotNull(ca.openThread(seeded[0].id, team))
        assertNotNull(ca.setPinned(seeded[1].id, true))
        assertNotNull(ca.toggleReaction(seeded[2].id, "thumbsup"))
        val beforeRoot = ca.activeThreadRoot
        val beforeReplies = ca.activeThreadReplies.toList()
        val beforePinned = ca.pinnedPosts.toList()
        val beforeReactions = ca.reactionsByPost.toMap()

        assertEquals("non-member thread HTTP status", 403, http.get("$base/api/v4/posts/${secretPost.id}/thread?limit=60", a.token, 512 * 1024).status)
        assertNull(ca.openThread(secretPost.id, team))
        assertEquals(beforeRoot, ca.activeThreadRoot)
        assertEquals(beforeReplies, ca.activeThreadReplies)
        assertTrue(ca.permissionMessage.orEmpty().contains("Permission"))

        assertEquals(403, http.get("$base/api/v4/posts/${secretPost.id}/reactions", a.token, 256 * 1024).status)
        val rawAddBody = uniffi.rustchat_lite_ffi.buildAddReactionBody(a.canonicalId, secretPost.id, "thumbsup").toByteArray()
        assertEquals(403, http.postJson("$base/api/v4/reactions", a.token, rawAddBody, 256 * 1024).status)
        assertFalse(ca.toggleReaction(secretPost.id, "thumbsup"))
        assertEquals(beforeReactions, ca.reactionsByPost)

        assertEquals(403, http.postJson("$base/api/v4/posts/${secretPost.id}/pin", a.token, ByteArray(0), 256 * 1024).status)
        assertNull(ca.setPinned(secretPost.id, true))
        assertEquals(beforePinned, ca.pinnedPosts)

        assertEquals(403, http.get("$base/api/v4/files/${secretFile.id}", a.token, 256 * 1024).status)
        assertEquals(403, http.get("$base${fileInfoPath(secretFile.id)}", a.token, 65_536).status)
        ca.ensureFileInfos(listOf(secretFile.id))
        assertNull(ca.fileInfosById[secretFile.id])
        assertEquals(beforePinned, ca.pinnedPosts)
        assertEquals(beforeRoot, ca.activeThreadRoot)
        println("LIVE_579_SEARCH p0=${ids0.size} p1=${ids1.size} union=8 overlap=0 private_exclusion=ok forbidden_403_state_unchanged=ok")
    }

    @Test fun liveReactionsCrossUserAllCuratedNamesAndPinByOtherMember() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val b = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        val ca = controller(base, a.token, a.canonicalId)
        val cb = controller(base, b.token, b.canonicalId)
        assertNotNull(ca.loadCapabilities()); assertNotNull(cb.loadCapabilities())
        assertTrue(ca.canUseReactions())
        val post = createPost(base, b.token, pub, "reaction target ${UUID.randomUUID()}")

        assertTrue(ca.toggleReaction(post.id, "thumbsup"))
        cb.loadReactionsForVisiblePosts(listOf(post.id))
        assertTrue(cb.reactionsByPost[post.id].orEmpty().any { it.userId == a.canonicalId && it.emojiName == "thumbsup" })
        assertTrue(cb.toggleReaction(post.id, "heart"))
        ca.loadReactionsForVisiblePosts(listOf(post.id))
        val both = ca.reactionsByPost[post.id].orEmpty()
        assertTrue(both.any { it.userId == a.canonicalId && it.emojiName == "thumbsup" })
        assertTrue(both.any { it.userId == b.canonicalId && it.emojiName == "heart" })
        assertTrue(ca.toggleReaction(post.id, "thumbsup"))
        cb.loadReactionsForVisiblePosts(listOf(post.id))
        assertTrue(cb.reactionsByPost[post.id].orEmpty().none { it.userId == a.canonicalId && it.emojiName == "thumbsup" })
        assertTrue(cb.reactionsByPost[post.id].orEmpty().any { it.userId == b.canonicalId && it.emojiName == "heart" })

        // Prove every curated ASCII short name returns 201 and round-trips remove status OK.
        for (choice in AdvancedMessagingController.CURATED_REACTIONS) {
            val body = uniffi.rustchat_lite_ffi.buildAddReactionBody(a.canonicalId, post.id, choice.shortName).toByteArray()
            val add = http.postJson(uniffi.rustchat_lite_ffi.addReactionPath().let { "$base$it" }, a.token, body, 65_536)
            assertEquals("curated ${choice.shortName} expected 201, got ${add.status}", 201, add.status)
            val rec = parseReaction(add.body)
            assertEquals(choice.shortName, rec.emojiName)
            assertEquals(a.canonicalId, rec.userId)
            val delPath = uniffi.rustchat_lite_ffi.removeReactionPath(post.id, choice.shortName)
            val del = http.delete("$base$delPath", a.token, 65_536)
            assertTrue("remove ${choice.shortName} failed ${del.status}", del.status == 200)
            parseStatusOk(del.body)
        }

        val aPost = createPost(base, a.token, pub, "post by A pinned by B ${UUID.randomUUID()}")
        val pinnedByB = cb.setPinned(aPost.id, true)
        assertNotNull("B pin of A post failed: ${cb.errorMessage}", pinnedByB)
        assertEquals(true, pinnedByB!!.isPinned)
        assertNotNull(cb.loadPinnedPosts(pub))
        assertTrue(cb.pinnedPosts.any { it.id == aPost.id })
        val unpinnedByB = cb.setPinned(aPost.id, false)
        assertEquals(false, unpinnedByB?.isPinned)
        assertFalse(cb.pinnedPosts.any { it.id == aPost.id })
        println("LIVE_579_REACTIONS cross_user=ok curated_201=${AdvancedMessagingController.CURATED_REACTIONS.size} pin_by_peer=ok")
    }

    @Test fun liveStatusPushAndProfileNotifyPropsRestore() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val ca = controller(base, a.token, a.canonicalId)
        assertNotNull(ca.loadCapabilities())
        assertTrue("user statuses capability expected enabled", ca.canUseStatuses())
        assertTrue("notification load failed ${ca.notificationError}", ca.loadNotificationSettings())

        val originalStatus = parseUserStatus(mustOk(http.get("$base/api/v4/users/me/status", a.token, 65_536), "status").body).status
        val originalPush = pushPref(base, a.token)
        val originalProps = profileJson(base, a.token).getJSONObject("notify_props")
        val originalEmail = originalProps.optString("email")
        val originalDesktop = originalProps.optString("desktop")
        try {
            assertTrue("status away failed: ${ca.notificationError}", ca.updateStatus("away"))
            assertEquals("away", ca.currentStatus)
            assertEquals("away", parseUserStatus(mustOk(http.get("$base/api/v4/users/me/status", a.token, 65_536), "status2").body).status)

            assertTrue("push pref failed: ${ca.notificationError}", ca.updatePushPreference("mention"))
            assertEquals("mention", ca.pushPreference)
            assertEquals("mention", pushPref(base, a.token))

            assertTrue("notify_props patch failed: ${ca.notificationError}", ca.updateProfileNotifyProps(push = "mention"))
            val afterProps = profileJson(base, a.token).getJSONObject("notify_props")
            assertEquals("mention", afterProps.getString("push"))
            assertEquals(originalEmail, afterProps.optString("email"))
            assertEquals(originalDesktop, afterProps.optString("desktop"))
            assertTrue(afterProps.has("mark_unread") || !originalProps.has("mark_unread"))
        } finally {
            val restoreStatus = if (originalStatus in listOf("online", "away", "dnd", "offline")) originalStatus else "online"
            assertTrue(ca.updateStatus(restoreStatus))
            assertTrue(ca.updatePushPreference(originalPush))
            val restoreBody = JSONObject().put("notify_props", originalProps).toString().toByteArray()
            val restored = http.putJsonForLive("$base${profilePatchPath()}", a.token, restoreBody)
            assertEquals(200, restored.status)
            assertEquals(restoreStatus, parseUserStatus(mustOk(http.get("$base/api/v4/users/me/status", a.token, 65_536), "statusRestore").body).status)
            assertEquals(originalPush, pushPref(base, a.token))
            assertEquals(originalEmail, profileJson(base, a.token).getJSONObject("notify_props").optString("email"))
        }
        println("LIVE_579_PREFS status_restored=$originalStatus push_restored=$originalPush notify_props_preserved=ok")
    }

    private fun BoundedHttpClient.putJsonForLive(url: String, token: String, body: ByteArray): HttpResult {
        val req = okhttp3.Request.Builder().url(url).header("Authorization", "Bearer $token")
            .put(body.toRequestBody("application/json; charset=utf-8".toMediaType())).build()
        return execute(req, 512 * 1024)
    }

    @Test fun liveFilesUploadAttachMetadataInfoDownloadPreviewAndOutsiderForbidden() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val b = login(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
        val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID")); val team = normalizeId(arg("LITE_TEAM_ID"))
        val ca = controller(base, a.token, a.canonicalId)
        assertNotNull(ca.loadCapabilities())
        assertTrue("file upload capability", ca.canUploadFiles())
        assertTrue("file download capability", ca.canDownloadFiles())

        val png = pngBytes()
        val pngItem = ca.stageAttachment("pixel-579.png", png.size.toLong()) { ByteArrayInputStream(png) }
        val pngInfo = ca.startAttachmentUpload(pngItem, pub)
        assertNotNull("png upload failed ${ca.attachments.firstOrNull { it.id == pngItem }?.error}", pngInfo)
        val txtBytes = "Hello 579 UTF-8 ü\nsecond line".toByteArray(Charsets.UTF_8)
        val txtItem = ca.stageAttachment("note-579.txt", txtBytes.size.toLong()) { ByteArrayInputStream(txtBytes) }
        val txtInfo = ca.startAttachmentUpload(txtItem, pub)
        assertNotNull("txt upload failed ${ca.attachments.firstOrNull { it.id == txtItem }?.error}", txtInfo)
        assertEquals(2, ca.readyAttachmentIds.size)
        ca.consumeSpecificReadyFiles(listOf(pngInfo!!.id, txtInfo!!.id))
        assertTrue(ca.readyAttachmentIds.isEmpty())

        val msg = MessagingController(base, { a.token }, selfUserId = a.canonicalId)
        val sent = msg.sendMessageWithFiles(pub, "attached files 579 ${UUID.randomUUID()}", listOf(pngInfo.id, txtInfo.id))
        cleanupPosts.add(a.token to sent.id)
        assertEquals(setOf(pngInfo.id, txtInfo.id), sent.fileIds.toSet())

        val rawPostJson = JSONObject(mustOk(http.get("$base/api/v4/posts/${sent.id}", a.token, 2 * 1024 * 1024), "get post").body.toString(Charsets.UTF_8))
        assertEquals(2, rawPostJson.getJSONArray("file_ids").length())
        assertNotNull("post metadata must include files", rawPostJson.optJSONObject("metadata"))
        assertEquals(2, rawPostJson.getJSONObject("metadata").getJSONArray("files").length())

        assertEquals(200, http.get("$base${fileInfoPath(pngInfo.id)}", a.token, 65_536).let { it.also { r -> assertEquals(200, r.status) } }.status)
        val infoViaParse = parseFileInfo(mustOk(http.get("$base${fileInfoPath(pngInfo.id)}", a.token, 65_536), "info").body)
        assertEquals(pngInfo.id, infoViaParse.id)
        assertTrue(infoViaParse.hasPreviewImage)
        ca.ensureFileInfos(listOf(pngInfo.id, txtInfo.id))
        assertEquals("image", filePreviewPolicy("image/png"))
        assertEquals("text_metadata", filePreviewPolicy("text/plain"))
        assertEquals("download_only", filePreviewPolicy("application/pdf"))

        val previewBmp = ca.loadImagePreview(pngInfo.id, thumbnail = false)
        assertNotNull("preview decode failed: ${ca.downloadsByFileId[pngInfo.id]?.error}", previewBmp)
        assertTrue(previewBmp!!.width <= 1024 && previewBmp.height <= 1024)
        assertTrue(previewDecodePlan(infoViaParse.width, infoViaParse.height, 1024L).canDecode)
        assertNotNull("thumbnail decode failed", ca.loadImagePreview(pngInfo.id, thumbnail = true))
        val downloadedPng = ca.downloadAttachment(pngInfo.id)
        assertNotNull("png download failed ${ca.downloadsByFileId[pngInfo.id]?.error}", downloadedPng)
        assertTrue(png.contentEquals(downloadedPng!!.readBytes()))
        val downloadedTxt = ca.downloadAttachment(txtInfo.id)
        assertNotNull(downloadedTxt)
        assertTrue(txtBytes.contentEquals(downloadedTxt!!.readBytes()))
        assertTrue(downloadedPng.canonicalPath.startsWith(ca.tempDirectory.canonicalPath + "/"))
        assertTrue(ca.tempCacheBytes <= TempFileCache.DEFAULT_MAX_TEMP_BYTES)

        // Outsider A cannot upload to B-only private channel, and cannot read B's private file.
        val bOnly = createPrivateChannel(base, b.token, team, "bonly579")
        val uniqueName = "a-rejected-${UUID.randomUUID().toString().replace("-", "").take(10)}.txt"
        val aBytes = "A forbidden bytes".toByteArray()
        val directFail = transport(base, a.token, "a-direct-fail").uploadFile(bOnly.id, UploadStreamSource(uniqueName, aBytes.size.toLong()) { ByteArrayInputStream(aBytes) })
        assertEquals("A upload to B-only channel expected 403", 403, directFail.status)
        val failItem = ca.stageAttachment(uniqueName, aBytes.size.toLong()) { ByteArrayInputStream(aBytes) }
        assertNull(ca.startAttachmentUpload(failItem, bOnly.id))
        assertNull(ca.attachments.first { it.id == failItem }.fileId)
        assertTrue(ca.attachments.first { it.id == failItem }.error.orEmpty().contains("Permission"))

        val searchB = http.postJson("$base/api/v4/files/search", b.token, JSONObject().put("terms", uniqueName).toString().toByteArray(), 128 * 1024)
        assertEquals(200, searchB.status)
        val bSearchObj = JSONObject(searchB.body.toString(Charsets.UTF_8))
        val infosArr = bSearchObj.optJSONArray("file_infos")
        assertTrue("B must see zero persisted A attachment info", infosArr == null || infosArr.length() == 0)
        assertFalse(bSearchObj.toString().contains(uniqueName))

        val bOnlyBytes = "B private secret file".toByteArray()
        val bUp = transport(base, b.token, "b-priv-up").uploadFile(bOnly.id, UploadStreamSource("b-only.txt", bOnlyBytes.size.toLong()) { ByteArrayInputStream(bOnlyBytes) })
        assertEquals(201, bUp.status)
        val bOnlyFile = parseFileUploadResponse(bUp.body).fileInfos.first()
        assertEquals(403, http.get("$base/api/v4/files/${bOnlyFile.id}", a.token, 65_536).status)
        assertEquals(403, http.get("$base${fileInfoPath(bOnlyFile.id)}", a.token, 65_536).status)
        try {
            transport(base, a.token, "a-dl-forbidden").downloadFile(bOnlyFile.id, bOnlyFile.name, bOnlyFile.size)
            fail("A download from B-only channel should fail 403")
        } catch (e: AdvancedHttpException) { assertEquals(403, e.status) }
        println("LIVE_579_FILES upload_attach=ok metadata_files=2 preview_thumb_decode=ok byte_download_equal=ok outsider_403_and_zero_persisted=ok")
    }

    private class SlowByteInputStream(data: ByteArray) : ByteArrayInputStream(data) {
        override fun read(b: ByteArray, off: Int, len: Int): Int {
            Thread.sleep(8)
            return super.read(b, off, minOf(len, 8192))
        }
    }

    @Test fun liveInFlightUploadCancelAndAccountSwitchAndLogoutPurgeTempAndState() {
        val base = liveBase()
        val a = login(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
        val pub = normalizeId(arg("LITE_PUBLIC_CHANNEL_ID"))
        val tA = transport(base, a.token, "cancel-acct")
        val ca = AdvancedMessagingController(cacheRoot, base, { a.token }, a.canonicalId, true, tA).also { controllers.add(it) }
        assertNotNull(ca.loadCapabilities())

        val slowBytes = ByteArray(2 * 1024 * 1024) { 'x'.code.toByte() }
        val itemId = ca.stageAttachment("slow-cancel.txt", slowBytes.size.toLong()) { SlowByteInputStream(slowBytes) }
        val workerResult = AtomicReference<FileInfoRecord?>(null)
        val w = Thread { workerResult.set(ca.startAttachmentUpload(itemId, pub)) }
        w.start()
        val deadline = System.currentTimeMillis() + 3_000
        while (System.currentTimeMillis() < deadline && ca.attachments.firstOrNull { it.id == itemId }?.uploading != true) Thread.sleep(20)
        assertTrue(ca.attachments.first { it.id == itemId }.uploading)
        Thread.sleep(150)
        ca.cancelAttachmentUpload(itemId)
        assertFalse(ca.attachments.first { it.id == itemId }.uploading)
        w.join(6_000)
        assertFalse("in-flight upload worker must cancel promptly", w.isAlive)
        assertNull(workerResult.get())
        assertNull(ca.attachments.first { it.id == itemId }.fileId)
        assertTrue(ca.readyAttachmentIds.isEmpty())
        assertEquals(0, tA.activeCallCount)
        assertTrue((tA.tempCache.directory.listFiles() ?: emptyArray()).none { it.name.endsWith(".part") })
        ca.close()

        // Full LiteAppState logout and account switch lifecycle with real server login.
        val store = SecureSessionStore(context)
        store.clearAll()
        val state = LiteAppState(context, allowInsecureLocal = true)
        try {
            state.setForeground(false)
            state.loginPassword(base, arg("LITE_LIVE_USER_A"), arg("LITE_LIVE_PASS_A"))
            assertEquals(state.statusBanner, "channels", state.screen)
            val adv1 = state.advanced ?: throw AssertionError("missing advanced controller after login")
            assertNotNull(adv1.loadCapabilities())
            val smallBytes = "small cached download".toByteArray()
            val sItem = adv1.stageAttachment("cache-me.txt", smallBytes.size.toLong()) { ByteArrayInputStream(smallBytes) }
            val sInfo = adv1.startAttachmentUpload(sItem, pub) ?: throw AssertionError("seed upload failed ${adv1.attachments.firstOrNull { it.id == sItem }?.error}")
            val cached = adv1.downloadAttachment(sInfo.id)
            assertNotNull(cached)
            val adv1TempDir = adv1.tempDirectory
            assertTrue(adv1TempDir.isDirectory && adv1TempDir.listFiles().orEmpty().isNotEmpty())

            val itemSlow = adv1.stageAttachment("slow-logout.txt", slowBytes.size.toLong()) { SlowByteInputStream(slowBytes) }
            val w2 = Thread { adv1.startAttachmentUpload(itemSlow, pub) }
            w2.start()
            val d2 = System.currentTimeMillis() + 3_000
            while (System.currentTimeMillis() < d2 && adv1.attachments.firstOrNull { it.id == itemSlow }?.uploading != true) Thread.sleep(20)
            assertTrue(adv1.attachments.first { it.id == itemSlow }.uploading)
            state.logout()
            w2.join(6_000)
            assertFalse(w2.isAlive)
            assertEquals("login", state.screen)
            assertNull(state.advanced)
            assertFalse("logout must delete account temp directory", adv1TempDir.exists())
            assertTrue(adv1.attachments.isEmpty() && adv1.fileInfosById.isEmpty() && adv1.activeThreadRoot == null)

            // Fresh switch to B in the same app state gets a clean separate controller and temp dir.
            state.loginPassword(base, arg("LITE_LIVE_USER_B"), arg("LITE_LIVE_PASS_B"))
            assertEquals("channels", state.screen)
            val advB = state.advanced ?: throw AssertionError("missing B advanced controller")
            assertTrue(advB !== adv1)
            assertTrue(advB.tempDirectory != adv1TempDir)
            assertTrue(advB.attachments.isEmpty() && advB.followedThreads.isEmpty() && advB.searchResults.isEmpty())
            state.logout()
            assertEquals("login", state.screen)
            assertNull(store.active())
        } finally {
            state.logout()
            state.close()
            store.clearAll()
        }
        println("LIVE_579_LIFECYCLE upload_cancel=ok logout_temp_purged=ok switch_isolated=ok")
    }

}
