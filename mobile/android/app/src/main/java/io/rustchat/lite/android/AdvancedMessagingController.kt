package io.rustchat.lite.android

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import org.json.JSONArray
import org.json.JSONObject
import uniffi.rustchat_lite_ffi.AdvancedCapabilityFlagsRecord
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FileInfoRecord
import uniffi.rustchat_lite_ffi.PostRecord
import uniffi.rustchat_lite_ffi.ReactionRecord
import uniffi.rustchat_lite_ffi.SearchPostsPageRecord
import uniffi.rustchat_lite_ffi.ThreadListRecord
import uniffi.rustchat_lite_ffi.ThreadPostsPageRecord
import uniffi.rustchat_lite_ffi.ThreadRecord
import uniffi.rustchat_lite_ffi.UserStatusRecord
import uniffi.rustchat_lite_ffi.addReactionPath
import uniffi.rustchat_lite_ffi.buildAddReactionBody
import uniffi.rustchat_lite_ffi.buildProfileNotifyPropsPatch
import uniffi.rustchat_lite_ffi.buildPushPreferenceBody
import uniffi.rustchat_lite_ffi.buildReplyBody
import uniffi.rustchat_lite_ffi.buildSearchBody
import uniffi.rustchat_lite_ffi.buildStatusBody
import uniffi.rustchat_lite_ffi.fileInfoPath
import uniffi.rustchat_lite_ffi.filePreviewPath
import uniffi.rustchat_lite_ffi.filePreviewPolicy
import uniffi.rustchat_lite_ffi.fileThumbnailPath
import uniffi.rustchat_lite_ffi.followedThreadsPath
import uniffi.rustchat_lite_ffi.isUnsupportedApiError
import uniffi.rustchat_lite_ffi.listReactionsPath
import uniffi.rustchat_lite_ffi.mergeProfileNotifyProps
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.parseAdvancedCapabilities
import uniffi.rustchat_lite_ffi.parseFileInfo
import uniffi.rustchat_lite_ffi.parseFileUploadResponse
import uniffi.rustchat_lite_ffi.parsePinnedPosts
import uniffi.rustchat_lite_ffi.parsePost
import uniffi.rustchat_lite_ffi.parseReaction
import uniffi.rustchat_lite_ffi.parseReactionList
import uniffi.rustchat_lite_ffi.parseSearchPostsPage
import uniffi.rustchat_lite_ffi.parseStatusOk
import uniffi.rustchat_lite_ffi.parseThread
import uniffi.rustchat_lite_ffi.parseThreadList
import uniffi.rustchat_lite_ffi.parseThreadPostsPage
import uniffi.rustchat_lite_ffi.parseUserStatus
import uniffi.rustchat_lite_ffi.pinPostPath
import uniffi.rustchat_lite_ffi.pinnedPostsPath
import uniffi.rustchat_lite_ffi.previewDecodePlan
import uniffi.rustchat_lite_ffi.profilePatchPath
import uniffi.rustchat_lite_ffi.removeReactionPath
import uniffi.rustchat_lite_ffi.replyPostPath
import uniffi.rustchat_lite_ffi.teamSearchPath
import uniffi.rustchat_lite_ffi.threadFollowingPath
import uniffi.rustchat_lite_ffi.threadMarkReadPath
import uniffi.rustchat_lite_ffi.threadPostsPath
import uniffi.rustchat_lite_ffi.unpinPostPath
import uniffi.rustchat_lite_ffi.updateMyStatusPath
import uniffi.rustchat_lite_ffi.userPreferencesPath
import uniffi.rustchat_lite_ffi.validateAttachment
import uniffi.rustchat_lite_ffi.validateUploadBatchBytes

internal data class ReactionChoice(val label: String, val shortName: String)

internal data class AttachmentUploadItem(
    val id: String,
    val displayName: String,
    val sizeBytes: Long,
    val progress: Int = 0,
    val uploading: Boolean = false,
    val error: String? = null,
    val fileId: String? = null,
    val source: UploadStreamSource? = null,
    val cancelled: Boolean = false,
)

internal data class AttachmentDownloadState(
    val fileId: String,
    val downloading: Boolean = false,
    val progress: Int = 0,
    val file: File? = null,
    val downloadedBytes: Long = 0L,
    val error: String? = null,
    val cancelled: Boolean = false,
    val previewPolicy: String = "download_only",
    val previewBitmap: Bitmap? = null,
    val previewLoading: Boolean = false,
)

internal class AdvancedMessagingController(
    private val contextCacheDir: File,
    private val origin: String,
    private val tokenProvider: () -> String?,
    val selfUserId: String,
    allowInsecureLocal: Boolean = false,
    private val transport: AdvancedTransport = AdvancedMessagingTransport(
        origin = origin,
        tokenProvider = tokenProvider,
        allowInsecureLocal = allowInsecureLocal,
        cacheRoot = contextCacheDir,
        accountKey = "$origin|$selfUserId",
    ),
) {
    private val canonicalSelfId: String = try { normalizeId(selfUserId) } catch (_: FfiException) {
        throw IllegalArgumentException("selfUserId must be a canonical real user id")
    }
    private val lock = Any()
    @Volatile private var generation = 1L
    @Volatile private var closed = false

    var capabilities by mutableStateOf<AdvancedCapabilityFlagsRecord?>(null); private set
    var unsupportedFeatures by mutableStateOf<Set<String>>(emptySet()); private set
    var errorMessage by mutableStateOf<String?>(null); private set
    var permissionMessage by mutableStateOf<String?>(null); private set

    var followedThreads by mutableStateOf<List<ThreadRecord>>(emptyList()); private set
    var followedTotal by mutableStateOf(0L); private set
    var followedPage by mutableStateOf(0L); private set
    var followedHasMore by mutableStateOf(false); private set
    var followedLoading by mutableStateOf(false); private set
    var followedTeamId by mutableStateOf<String?>(null); private set
    var followedUnreadOnly by mutableStateOf(false); private set

    var activeThreadId by mutableStateOf<String?>(null); private set
    var activeThreadTeamId by mutableStateOf<String?>(null); private set
    var activeThreadRoot by mutableStateOf<PostRecord?>(null); private set
    var activeThreadReplies by mutableStateOf<List<PostRecord>>(emptyList()); private set
    var activeThreadNextCursor by mutableStateOf<String?>(null); private set
    var activeThreadLoading by mutableStateOf(false); private set
    var activeThreadFollowing by mutableStateOf(false); private set
    var threadError by mutableStateOf<String?>(null); private set
    var replyDraft by mutableStateOf(""); private set
    var replySending by mutableStateOf(false); private set
    var replyError by mutableStateOf<String?>(null); private set
    var replyClientMsgId by mutableStateOf<String?>(null); private set

    var searchQuery by mutableStateOf(""); private set
    var searchResults by mutableStateOf<List<PostRecord>>(emptyList()); private set
    var searchHasMore by mutableStateOf(false); private set
    var searchPage by mutableStateOf(0L); private set
    var searchPerPage by mutableStateOf(50L); private set
    var searchLoading by mutableStateOf(false); private set
    var searchUnsupported by mutableStateOf(false); private set
    var searchError by mutableStateOf<String?>(null); private set

    var reactionsByPost by mutableStateOf<Map<String, List<ReactionRecord>>>(emptyMap()); private set
    var pinnedPosts by mutableStateOf<List<PostRecord>>(emptyList()); private set
    var pinnedHasMore by mutableStateOf(false); private set
    var pinnedChannelId by mutableStateOf<String?>(null); private set
    var pinnedLoading by mutableStateOf(false); private set

    var currentStatus by mutableStateOf<String?>(null); private set
    var pushPreference by mutableStateOf("all"); private set
    var notifyPropsJson by mutableStateOf("{}"); private set
    var notificationsLoading by mutableStateOf(false); private set
    var notificationError by mutableStateOf<String?>(null); private set

    var attachments by mutableStateOf<List<AttachmentUploadItem>>(emptyList()); private set
    var readyAttachmentIds by mutableStateOf<List<String>>(emptyList()); private set
    var fileInfosById by mutableStateOf<Map<String, FileInfoRecord>>(emptyMap()); private set
    var downloadsByFileId by mutableStateOf<Map<String, AttachmentDownloadState>>(emptyMap()); private set

    private val followingByThread = HashMap<String, Boolean>()
    private var pendingReplyKey: String? = null
    private var pendingReplySignature: String? = null
    private var threadOpenSeq: Long = 0L
    private var searchSeq: Long = 0L
    private val uploadHandles = ConcurrentHashMap<String, AdvancedCallHandle>()
    private val downloadHandles = ConcurrentHashMap<String, AdvancedCallHandle>()
    private val tempCache: TempFileCache get() = transport.tempCache
    val stateGeneration: Long get() = generation
    val tempDirectory: File get() = tempCache.directory
    val tempCacheBytes: Long get() = tempCache.totalBytes()
    fun canUploadFiles(): Boolean = capabilities?.fileUpload == true && "files" !in unsupportedFeatures
    fun canDownloadFiles(): Boolean = capabilities?.fileDownload == true && "files" !in unsupportedFeatures
    fun canUseStatuses(): Boolean = capabilities?.userStatuses == true && "status" !in unsupportedFeatures
    fun canUseReactions(): Boolean = capabilities?.reactions == true && "reactions" !in unsupportedFeatures
    fun canSearch(): Boolean = !searchUnsupported && "search" !in unsupportedFeatures

    fun loadCapabilities(): AdvancedCapabilityFlagsRecord? {
        val g = generation
        return try {
            val res = transport.execute("GET", "/api/v4/config/client?format=old", maxResponseBytes = 256 * 1024)
            checkStatus(res)
            val parsed = parseAdvancedCapabilities(res.body)
            if (!isCurrent(g)) return null
            capabilities = parsed
            parsed
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g) && !isCancellation(t)) {
                capabilities = AdvancedCapabilityFlagsRecord(false, false, false, false, 50L, false)
                unsupportedFeatures = unsupportedFeatures + "capabilities"
            }
            null
        }
    }

    fun loadFollowedThreads(
        teamId: String,
        page: Long = 0L,
        perPage: Long = 25L,
        unread: Boolean = false,
        append: Boolean = false,
    ): ThreadListRecord? {
        val g = generation
        val path = try { followedThreadsPath("me", teamId, page.coerceAtLeast(0), perPage.coerceIn(1, 100), unread) }
            catch (_: FfiException) { threadError = "Invalid team or thread request."; return null }
        followedLoading = true
        threadError = null
        return try {
            val res = transport.execute("GET", path, maxResponseBytes = 2 * 1024 * 1024)
            checkStatus(res, "threads")
            val parsed = parseThreadList(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                val merged = if (append && followedTeamId == teamId) mergeThreads(followedThreads, parsed.threads) else parsed.threads
                followedThreads = merged.take(MAX_FOLLOWED_THREADS)
                followedTotal = parsed.total
                followedPage = page.coerceAtLeast(0)
                followedUnreadOnly = unread
                followedTeamId = teamId
                followedHasMore = parsed.threads.size.toLong() == perPage.coerceIn(1, 100) &&
                    followedThreads.size < parsed.total.coerceAtMost(MAX_FOLLOWED_THREADS.toLong())
                for (t in parsed.threads) followingByThread[t.id] = t.isFollowing
                activeThreadId?.let { id -> activeThreadFollowing = followingByThread[id] ?: activeThreadFollowing }
            }
            followedLoading = false
            parsed
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                followedLoading = false
                threadError = messageFor(t, "Threads unavailable.")
            }
            null
        }
    }

    fun loadMoreFollowedThreads(): ThreadListRecord? {
        val team = followedTeamId ?: return null
        if (!followedHasMore || followedLoading) return null
        return loadFollowedThreads(team, followedPage + 1, 25, followedUnreadOnly, append = true)
    }

    fun openThread(threadOrRootId: String, teamId: String, limit: Long = 60L): ThreadPostsPageRecord? {
        val g = generation
        val seq = synchronized(lock) { ++threadOpenSeq }
        clearErrorMessages()
        clearComposerAttachments()
        val path = try { threadPostsPath(threadOrRootId, limit, null) }
            catch (_: FfiException) { threadError = "Invalid thread id."; return null }
        synchronized(lock) { if (seq == threadOpenSeq) activeThreadLoading = true }
        threadError = null
        return try {
            val res = transport.execute("GET", path, maxResponseBytes = 4 * 1024 * 1024)
            checkStatus(res, "threads")
            val pageData = parseThreadPostsPage(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                if (seq != threadOpenSeq) return null
                activeThreadId = pageData.root.id
                activeThreadTeamId = teamId
                activeThreadRoot = pageData.root
                activeThreadReplies = pageData.replies.take(MAX_CACHED_THREAD_POSTS - 1)
                activeThreadNextCursor = if (activeThreadReplies.size >= MAX_CACHED_THREAD_POSTS - 1) null else pageData.nextCursor
                activeThreadFollowing = followingByThread[pageData.root.id]
                    ?: followingByThread[threadOrRootId] ?: false
                activeThreadLoading = false
                replyDraft = ""
                pendingReplyKey = null
                pendingReplySignature = null
                replyClientMsgId = null
                replyError = null
            }
            pageData
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g) && synchronized(lock) { seq == threadOpenSeq }) {
                activeThreadLoading = false
                threadError = messageFor(t, "Thread unavailable.")
            }
            null
        }
    }

    fun loadMoreThreadReplies(limit: Long = 60L): ThreadPostsPageRecord? {
        val threadId = activeThreadId ?: return null
        val cursor = activeThreadNextCursor ?: return null
        if (activeThreadLoading) return null
        val g = generation
        val path = try { threadPostsPath(threadId, limit, cursor) } catch (_: FfiException) { return null }
        activeThreadLoading = true
        return try {
            val res = transport.execute("GET", path, maxResponseBytes = 4 * 1024 * 1024)
            checkStatus(res, "threads")
            val pageData = parseThreadPostsPage(res.body)
            if (!isCurrent(g) || activeThreadId != threadId) return null
            synchronized(lock) {
                val existing = activeThreadReplies.associateBy { it.id }
                val incoming = pageData.replies.filter { it.id != activeThreadRoot?.id }
                val merged = (activeThreadReplies.map { existing[it.id] ?: it } + incoming)
                    .distinctBy { it.id }
                    .take(MAX_CACHED_THREAD_POSTS - 1)
                activeThreadReplies = merged
                activeThreadNextCursor = if (merged.size >= MAX_CACHED_THREAD_POSTS - 1) null else pageData.nextCursor
                activeThreadLoading = false
            }
            pageData
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                activeThreadLoading = false
                threadError = messageFor(t, "More replies unavailable.")
            }
            null
        }
    }

    fun updateReplyDraft(value: String) {
        if (closed) return
        if (replyDraft != value && !replySending) {
            replyDraft = value
        }
    }

    fun replyToActiveThread(message: String = replyDraft, fileIds: List<String> = readyAttachmentIds): PostRecord? {
        val root = activeThreadRoot ?: run { replyError = "Open a thread first."; return null }
        if (replySending) return null
        val canonicalFiles = fileIds.map { runCatching { normalizeId(it) }.getOrNull() ?: it }.distinct().take(MAX_FILES_PER_MESSAGE)
        if (canonicalFiles.any { fid -> fileInfosById[fid]?.channelId?.let { it != root.channelId } == true }) {
            replyError = "Attachment belongs to another channel — remove it before replying."
            return null
        }
        val g = generation
        val sig = "${root.id}\n$message\n${canonicalFiles.sorted().joinToString(",")}"
        val key = if (pendingReplySignature == sig && pendingReplyKey != null) pendingReplyKey!!
            else UUID.randomUUID().toString().also { pendingReplyKey = it; pendingReplySignature = sig }
        replyClientMsgId = key
        val body = try { buildReplyBody(root.channelId, message, root.id, canonicalFiles, key).toByteArray(Charsets.UTF_8) }
            catch (_: FfiException) { replyError = "Enter a reply (or attach a file) before sending."; return null }
        replySending = true
        replyError = null
        clearErrorMessages()
        return try {
            val res = transport.execute("POST", replyPostPath(), body, 2 * 1024 * 1024)
            checkStatus(res)
            val post = parsePost(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                if (activeThreadRoot?.id == root.id || activeThreadId == root.id) {
                    if (post.id != root.id) activeThreadReplies = (activeThreadReplies + post).distinctBy { it.id }.take(MAX_CACHED_THREAD_POSTS - 1)
                    replyDraft = ""
                    pendingReplyKey = null
                    pendingReplySignature = null
                    replyClientMsgId = null
                    consumeReadyFileIdsInternal(canonicalFiles)
                }
                replySending = false
                clearErrorMessages()
            }
            post
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                replySending = false
                replyError = messageFor(t, "Reply could not be confirmed — retry uses the same message key.")
            }
            null
        }
    }

    fun setThreadFollowing(threadId: String, teamId: String, follow: Boolean): ThreadRecord? {
        val g = generation
        return try {
            val path = threadFollowingPath("me", teamId, threadId)
            val res = transport.execute(if (follow) "PUT" else "DELETE", path, if (follow) ByteArray(0) else null, 256 * 1024)
            checkStatus(res, "threads")
            val record = parseThread(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                followingByThread[record.id] = record.isFollowing
                if (activeThreadId == record.id || activeThreadId == threadId) activeThreadFollowing = record.isFollowing
                followedThreads = followedThreads.map { if (it.id == record.id) record else it }
            }
            record
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) threadError = messageFor(t, "Follow setting could not be changed.")
            null
        }
    }

    fun markThreadRead(threadId: String, teamId: String, timestampMs: Long = System.currentTimeMillis()): ThreadRecord? {
        val g = generation
        return try {
            val path = threadMarkReadPath("me", teamId, threadId, timestampMs)
            val res = transport.execute("PUT", path, ByteArray(0), 256 * 1024)
            checkStatus(res, "threads")
            val record = parseThread(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                followedThreads = followedThreads.map { if (it.id == record.id) record else it }
            }
            record
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) threadError = messageFor(t, "Mark read failed.")
            null
        }
    }

    fun searchTeam(teamId: String, terms: String, page: Long = 0L, perPage: Long = 50L, expectedPageFrom: Long? = null): SearchPostsPageRecord? {
        if (!canSearch()) {
            searchError = "Search is unavailable on this server."
            return null
        }
        val effectivePerPage = perPage.coerceIn(1, 200)
        val effectivePage = page.coerceAtLeast(0)
        val path = try { teamSearchPath(teamId) } catch (_: FfiException) { searchError = "Invalid team id."; return null }
        val body = try { buildSearchBody(terms, effectivePage, effectivePerPage).toByteArray(Charsets.UTF_8) }
            catch (_: FfiException) { searchError = "Use a plain search phrase (1–256 characters, no operators required)."; return null }
        val g = generation
        val s = synchronized(lock) { ++searchSeq }
        clearErrorMessages()
        searchLoading = true
        searchError = null
        return try {
            val res = transport.execute("POST", path, body, 4 * 1024 * 1024)
            if (isUnsupportedApiError(res.status.toLong(), res.header("x-mm-compat"))) {
                if (isCurrent(g) && synchronized(lock) { s == searchSeq }) {
                    searchUnsupported = true
                    unsupportedFeatures = unsupportedFeatures + "search"
                    searchHasMore = false
                    searchLoading = false
                    searchError = "Search is unavailable on this server."
                }
                return null
            }
            checkStatus(res)
            val parsed = parseSearchPostsPage(res.body, effectivePerPage)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                if (s != searchSeq || (expectedPageFrom != null && searchPage != expectedPageFrom)) return null
                val merged = if (effectivePage == 0L) parsed.posts else (searchResults + parsed.posts).distinctBy { it.id }
                searchResults = merged.take(MAX_SEARCH_RESULTS)
                searchQuery = terms.trim()
                searchPage = effectivePage
                searchPerPage = effectivePerPage
                searchHasMore = parsed.hasMore && searchResults.size < MAX_SEARCH_RESULTS
                searchLoading = false
            }
            parsed
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g) && synchronized(lock) { s == searchSeq }) {
                searchLoading = false
                searchError = messageFor(t, "Search failed.")
            }
            null
        }
    }

    fun searchNextPage(teamId: String): SearchPostsPageRecord? {
        val q: String; val nextPage: Long; val pp: Long
        synchronized(lock) {
            if (!searchHasMore || searchLoading || searchUnsupported) return null
            q = searchQuery; nextPage = searchPage + 1; pp = searchPerPage
        }
        return searchTeam(teamId, q, nextPage, pp, expectedPageFrom = nextPage - 1)
    }

    fun loadReactionsForVisiblePosts(postIds: Collection<String>, background: Boolean = false): Map<String, List<ReactionRecord>> {
        val bounded = postIds.take(MAX_VISIBLE_REACTION_POSTS).mapNotNull { runCatching { normalizeId(it) }.getOrNull() }
        if (bounded.isEmpty()) return emptyMap()
        val g = generation
        val collected = LinkedHashMap<String, List<ReactionRecord>>()
        for (pid in bounded) {
            try {
                val path = listReactionsPath(pid)
                val res = transport.execute("GET", path, maxResponseBytes = 2 * 1024 * 1024)
                if (isUnsupportedApiError(res.status.toLong(), res.header("x-mm-compat"))) {
                    if (isCurrent(g)) {
                        unsupportedFeatures = unsupportedFeatures + "reactions"
                        if (!background) errorMessage = "Reactions are unavailable on this server."
                    }
                    return emptyMap()
                }
                checkStatus(res, "reactions")
                collected[pid] = parseReactionList(res.body)
            } catch (t: Throwable) {
                if (t is CancellationException) throw t
                if (!background && isCurrent(g)) {
                    errorMessage = messageFor(t, "Reactions could not be loaded.")
                }
                if (t is AdvancedHttpException && t.status == 403) return emptyMap()
            }
        }
        if (!isCurrent(g)) return emptyMap()
        synchronized(lock) { reactionsByPost = boundedReactionsMap(reactionsByPost + collected) }
        return collected
    }

    fun toggleReaction(postId: String, emojiName: String): Boolean {
        if (!canUseReactions()) {
            errorMessage = if ("reactions" in unsupportedFeatures) "Reactions are unavailable on this server." else "Reactions are disabled on this server."
            return false
        }
        val pid = try { normalizeId(postId) } catch (_: FfiException) { return false }
        val hasMine = reactionsByPost[pid].orEmpty().any { it.userId == canonicalSelfId && it.emojiName == emojiName }
        val g = generation
        return try {
            if (hasMine) {
                val res = transport.execute("DELETE", removeReactionPath(pid, emojiName), null, 256 * 1024)
                checkStatus(res, "reactions")
                parseStatusOk(res.body)
                if (!isCurrent(g)) return false
                synchronized(lock) {
                    reactionsByPost = boundedReactionsMap(reactionsByPost + (pid to reactionsByPost[pid].orEmpty().filterNot { it.userId == canonicalSelfId && it.emojiName == emojiName }))
                }
            } else {
                val body = buildAddReactionBody(canonicalSelfId, pid, emojiName).toByteArray(Charsets.UTF_8)
                val res = transport.execute("POST", addReactionPath(), body, 256 * 1024)
                checkStatus(res, "reactions")
                val created = parseReaction(res.body)
                if (!isCurrent(g)) return false
                synchronized(lock) {
                    val current = reactionsByPost[pid].orEmpty().filterNot { it.userId == created.userId && it.emojiName == created.emojiName }
                    reactionsByPost = boundedReactionsMap(reactionsByPost + (pid to (current + created)))
                }
            }
            errorMessage = null
            true
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) errorMessage = messageFor(t, "Reaction could not be updated.")
            false
        }
    }

    fun loadPinnedPosts(channelId: String, page: Long = 0L, perPage: Long = 100L): List<PostRecord>? {
        clearErrorMessages()
        val effectivePerPage = perPage.coerceIn(1, 100)
        val path = try { pinnedPostsPath(channelId, page.coerceAtLeast(0), effectivePerPage) }
            catch (_: FfiException) { errorMessage = "Invalid channel id."; return null }
        val g = generation
        pinnedLoading = true
        return try {
            val res = transport.execute("GET", path, maxResponseBytes = 4 * 1024 * 1024)
            checkStatus(res)
            val parsed = parsePinnedPosts(res.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                pinnedChannelId = channelId
                pinnedPosts = parsed.posts.take(100)
                pinnedHasMore = parsed.order.size.toLong() == effectivePerPage
                pinnedLoading = false
            }
            parsed.posts
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                pinnedLoading = false
                errorMessage = messageFor(t, "Pinned posts unavailable.")
            }
            null
        }
    }

    fun setPinned(postId: String, pin: Boolean): PostRecord? {
        val pid = try { normalizeId(postId) } catch (_: FfiException) { errorMessage = "Invalid post id."; return null }
        val g = generation
        return try {
            val res = transport.execute("POST", if (pin) pinPostPath(pid) else unpinPostPath(pid), ByteArray(0), 64 * 1024)
            checkStatus(res)
            parseStatusOk(res.body)
            val postRes = transport.execute("GET", "/api/v4/posts/$pid", maxResponseBytes = 2 * 1024 * 1024)
            checkStatus(postRes)
            val post = parsePost(postRes.body)
            if (!isCurrent(g)) return null
            synchronized(lock) {
                if (!pin) {
                    pinnedPosts = pinnedPosts.filterNot { it.id == post.id }
                } else if (pinnedChannelId == null || pinnedChannelId == post.channelId) {
                    pinnedPosts = (listOf(post) + pinnedPosts.filterNot { it.id == post.id }).take(100)
                }
                activeThreadRoot?.let { r -> if (r.id == post.id) activeThreadRoot = post }
                activeThreadReplies = activeThreadReplies.map { if (it.id == post.id) post else it }
            }
            errorMessage = null
            post
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) errorMessage = messageFor(t, "Pin update was rejected by the server.")
            null
        }
    }

    fun loadNotificationSettings(): Boolean {
        val g = generation
        notificationsLoading = true
        notificationError = null
        return try {
            val profile = fetchMyProfile()
            val prefsRes = transport.execute("GET", userPreferencesPath(), maxResponseBytes = 512 * 1024)
            checkStatus(prefsRes)
            val prefs = parsePushPreference(prefsRes.body)
            var statusValue: UserStatusRecord? = null
            if (canUseStatuses()) {
                val statusRes = transport.execute("GET", "/api/v4/users/me/status", maxResponseBytes = 64 * 1024)
                checkStatus(statusRes, "status")
                statusValue = parseUserStatus(statusRes.body)
            }
            if (!isCurrent(g)) return false
            notifyPropsJson = profile.first
            pushPreference = prefs ?: pushPreference
            currentStatus = statusValue?.status ?: currentStatus
            notificationsLoading = false
            true
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                notificationsLoading = false
                notificationError = messageFor(t, "Notification settings unavailable.")
            }
            false
        }
    }

    fun updateStatus(status: String): Boolean {
        if (!canUseStatuses()) {
            notificationError = "Status updates are unavailable on this server."
            return false
        }
        val g = generation
        return try {
            val body = buildStatusBody(status, canonicalSelfId).toByteArray(Charsets.UTF_8)
            val res = transport.execute("PUT", updateMyStatusPath(), body, 64 * 1024)
            checkStatus(res, "status")
            val parsed = parseUserStatus(res.body)
            if (!isCurrent(g)) return false
            currentStatus = parsed.status
            notificationError = null
            true
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) notificationError = messageFor(t, "Status update failed.")
            false
        }
    }

    fun updatePushPreference(value: String): Boolean {
        val g = generation
        return try {
            val body = buildPushPreferenceBody(canonicalSelfId, value).toByteArray(Charsets.UTF_8)
            val res = transport.execute("PUT", userPreferencesPath(), body, 64 * 1024)
            checkStatus(res, "preferences")
            parseStatusOk(res.body)
            if (!isCurrent(g)) return false
            pushPreference = value
            notificationError = null
            true
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) notificationError = messageFor(t, "Push preference update failed.")
            false
        }
    }

    fun updateProfileNotifyProps(push: String? = null, email: String? = null, desktop: String? = null): Boolean {
        val g = generation
        return try {
            val current = fetchMyProfile().first
            val body = buildProfileNotifyPropsPatch(current, push, email, desktop).toByteArray(Charsets.UTF_8)
            val res = transport.execute("PUT", profilePatchPath(), body, 512 * 1024)
            checkStatus(res, "preferences")
            if (!isCurrent(g)) return false
            notifyPropsJson = runCatching { extractNotifyProps(String(res.body, Charsets.UTF_8)) }.getOrElse {
                mergeProfileNotifyProps(current, push, email, desktop)
            }
            notificationError = null
            true
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) notificationError = messageFor(t, "Profile notification update failed.")
            false
        }
    }

    private fun fetchMyProfile(): Pair<String, JSONObject> {
        val res = transport.execute("GET", "/api/v4/users/me", maxResponseBytes = 512 * 1024)
        checkStatus(res)
        val obj = try { JSONObject(String(res.body, Charsets.UTF_8)) } catch (_: Exception) { throw FfiException.InvalidJson() }
        return extractNotifyProps(obj) to obj
    }

    private fun extractNotifyProps(obj: JSONObject): String =
        obj.optJSONObject("notify_props")?.toString() ?: "{}"
    private fun extractNotifyProps(json: String): String = extractNotifyProps(JSONObject(json))

    private fun parsePushPreference(bytes: ByteArray): String? {
        val arr = try { JSONArray(String(bytes, Charsets.UTF_8)) } catch (_: Exception) { return null }
        for (i in 0 until minOf(arr.length(), 1000)) {
            val o = arr.optJSONObject(i) ?: continue
            if (o.optString("category") == "notifications" && o.optString("name") == "push") {
                val v = o.optString("value")
                if (v in listOf("all", "mention", "none")) return v
            }
        }
        return null
    }

    fun stageAttachment(filename: String, sizeBytes: Long, openStream: () -> InputStream): String {
        val id = UUID.randomUUID().toString()
        val safeDisplay = displayText(filename).take(255).ifBlank { "attachment" }
        val validated = try { validateAttachment(filename, sizeBytes) } catch (_: FfiException) { null }
        val stagedCount = attachments.count { it.error == null }
        val totalBytes = attachments.filter { it.error == null }.sumOf { it.sizeBytes } + sizeBytes.coerceAtLeast(0)
        val batchOk = runCatching { validateUploadBatchBytes(totalBytes); true }.getOrDefault(false)
        val error = when {
            validated == null -> "Unsupported file name, extension, or size (images ≤10 MiB; txt/md/pdf ≤25 MiB; zip ≤48 MiB)."
            stagedCount >= MAX_ATTACHMENT_ITEMS -> "Up to $MAX_ATTACHMENT_ITEMS attachments per message."
            !batchOk -> "Attachment batch exceeds the 48 MiB limit."
            else -> null
        }
        val item = AttachmentUploadItem(
            id = id,
            displayName = validated?.filename ?: safeDisplay,
            sizeBytes = sizeBytes.coerceAtLeast(0),
            error = error,
            source = if (error == null && validated != null) UploadStreamSource(validated.filename, sizeBytes, openStream) else null,
        )
        attachments = attachments + item
        return id
    }

    fun removeAttachment(itemId: String) {
        val item = attachments.firstOrNull { it.id == itemId } ?: return
        if (item.uploading) cancelAttachmentUpload(itemId)
        val fid = item.fileId
        attachments = attachments.filterNot { it.id == itemId }
        if (fid != null) readyAttachmentIds = readyAttachmentIds.filterNot { it == fid }
    }

    fun startAttachmentUpload(itemId: String, channelId: String): FileInfoRecord? {
        val item = attachments.firstOrNull { it.id == itemId } ?: return null
        if (item.error != null && item.fileId == null && item.source == null) return null
        if (item.uploading || item.fileId != null) return null
        if (item.error != null) {
            val others = attachments.filter { it.id != itemId && it.error == null }
            if (others.size >= MAX_ATTACHMENT_ITEMS || runCatching {
                    validateUploadBatchBytes(others.sumOf { it.sizeBytes } + item.sizeBytes)
                }.isFailure) {
                attachments = attachments.map { if (it.id == itemId) it.copy(error = "Remove another attachment before retrying.") else it }
                return null
            }
        }
        if (!canUploadFiles()) {
            attachments = attachments.map { if (it.id == itemId) it.copy(error = "File upload is disabled on this server.") else it }
            return null
        }
        val ch = try { normalizeId(channelId) } catch (_: FfiException) {
            attachments = attachments.map { if (it.id == itemId) it.copy(error = "Invalid channel.") else it }
            return null
        }
        val source = item.source ?: return null
        val g = generation
        val handle = AdvancedCallHandle()
        uploadHandles[itemId] = handle
        attachments = attachments.map { if (it.id == itemId) it.copy(uploading = true, progress = 0, error = null, cancelled = false) else it }
        return try {
            val res = transport.uploadFile(ch, source, handle) { sent, total ->
                if (isCurrent(g) && uploadHandles[itemId] === handle && !handle.isCancelled) {
                    val pct = if (total > 0) ((sent * 100L) / total).toInt().coerceIn(0, 99) else 0
                    attachments = attachments.map { if (it.id == itemId) it.copy(progress = pct) else it }
                }
            }
            if (!isCurrent(g) || handle.isCancelled || uploadHandles[itemId] !== handle) return null
            checkStatus(res, "files")
            val upload = parseFileUploadResponse(res.body)
            val info = upload.fileInfos.firstOrNull()
            if (info == null) {
                attachments = attachments.map { if (it.id == itemId) it.copy(uploading = false, error = "Server returned no uploaded file.") else it }
                return null
            }
            uploadHandles.remove(itemId)
            fileInfosById = fileInfosById + (info.id to info)
            attachments = attachments.map { if (it.id == itemId) it.copy(uploading = false, progress = 100, fileId = info.id, error = null) else it }
            if (info.id !in readyAttachmentIds) readyAttachmentIds = readyAttachmentIds + info.id
            errorMessage = null
            info
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            uploadHandles.remove(itemId, handle)
            if (isCurrent(g)) {
                val msg = if (handle.isCancelled || isCancellation(t)) "Upload cancelled." else messageFor(t, "Upload failed.")
                attachments = attachments.map {
                    if (it.id == itemId) it.copy(uploading = false, fileId = null, error = msg, cancelled = handle.isCancelled || isCancellation(t)) else it
                }
            }
            null
        }
    }

    fun cancelAttachmentUpload(itemId: String) {
        uploadHandles.remove(itemId)?.cancel()
        attachments = attachments.map {
            if (it.id == itemId && it.fileId == null) it.copy(uploading = false, cancelled = true, error = "Upload cancelled.") else it
        }
    }

    fun consumeReadyFileIds(): List<String> = synchronized(lock) {
        val ids = readyAttachmentIds.toList()
        consumeReadyFileIdsInternal(ids)
        ids
    }

    fun consumeSpecificReadyFiles(ids: List<String>) = synchronized(lock) { consumeReadyFileIdsInternal(ids) }

    fun clearComposerAttachments() = synchronized(lock) {
        readyAttachmentIds = emptyList()
        attachments = attachments.filter { it.uploading && it.fileId == null }
    }

    fun readDownloadedTextPreview(fileId: String, maxBytes: Int = 65_536): String? {
        val file = downloadsByFileId[fileId]?.file ?: return null
        if (!file.isFile) return null
        return try {
            file.inputStream().use { input ->
                val buf = ByteArray(maxBytes.coerceIn(1, 65_536))
                var total = 0
                while (total < buf.size) {
                    val n = input.read(buf, total, buf.size - total)
                    if (n <= 0) break
                    total += n
                }
                displayText(String(buf, 0, total, Charsets.UTF_8))
            }
        } catch (_: Exception) { null }
    }

    private fun consumeReadyFileIdsInternal(ids: List<String>) {
        if (ids.isEmpty()) return
        val set = ids.toSet()
        readyAttachmentIds = readyAttachmentIds.filterNot { it in set }
        attachments = attachments.filterNot { it.fileId in set }
    }

    fun ensureFileInfos(fileIds: Collection<String>) {
        val missing = fileIds.take(MAX_FILES_PER_MESSAGE).filter { it !in fileInfosById }.distinct().take(10)
        if (missing.isEmpty()) return
        val g = generation
        val fetched = LinkedHashMap<String, FileInfoRecord>()
        for (fid in missing) {
            try {
                val path = fileInfoPath(fid)
                val res = transport.execute("GET", path, maxResponseBytes = 64 * 1024)
                checkStatus(res, "files")
                val info = parseFileInfo(res.body)
                fetched[info.id] = info
            } catch (t: Throwable) {
                if (t is CancellationException) throw t
                if (isCurrent(g)) errorMessage = messageFor(t, "Attachment details unavailable.")
                if (t is AdvancedHttpException && (t.status == 403 || t.status == 501)) break
            }
        }
        if (isCurrent(g) && fetched.isNotEmpty()) {
            val merged = fileInfosById + fetched
            fileInfosById = if (merged.size <= 200) merged else merged.entries.toList().takeLast(200).associate { it.key to it.value }
            for (info in fetched.values) ensurePreviewState(info)
        }
    }

    private fun ensurePreviewState(info: FileInfoRecord) {
        if (downloadsByFileId.containsKey(info.id)) return
        downloadsByFileId = downloadsByFileId + (info.id to AttachmentDownloadState(info.id, previewPolicy = filePreviewPolicy(info.mimeType)))
    }

    fun previewPolicyFor(fileId: String): String = fileInfosById[fileId]?.mimeType?.let { filePreviewPolicy(it) } ?: "download_only"

    fun loadImagePreview(fileId: String, thumbnail: Boolean = false): Bitmap? {
        val info: FileInfoRecord = fileInfosById[fileId] ?: try {
            val path = fileInfoPath(fileId)
            val res = transport.execute("GET", path, maxResponseBytes = 64 * 1024)
            checkStatus(res, "files")
            parseFileInfo(res.body).also { fileInfosById = fileInfosById + (it.id to it) }
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            errorMessage = messageFor(t, "Attachment details unavailable.")
            return null
        }
        if (!canDownloadFiles()) {
            downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(error = "File download is disabled on this server."))
            return null
        }
        val policy = filePreviewPolicy(info.mimeType)
        ensurePreviewState(info)
        if (policy != "image") return null
        val g = generation
        downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(previewLoading = true, error = null))
        return try {
            val path = if (thumbnail) fileThumbnailPath(fileId) else filePreviewPath(fileId)
            val res = transport.execute("GET", path, maxResponseBytes = MAX_PREVIEW_BYTES)
            checkStatus(res, "files")
            if (!isCurrent(g)) return null
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(res.body, 0, res.body.size, bounds)
            val rawW = if (bounds.outWidth > 0) bounds.outWidth.toLong() else info.width
            val rawH = if (bounds.outHeight > 0) bounds.outHeight.toLong() else info.height
            val plan = try {
                if (rawW <= 0L || rawH <= 0L || rawW > 8192L || rawH > 8192L) null
                else previewDecodePlan(rawW, rawH, if (thumbnail) 400L else 1024L)
            } catch (_: FfiException) { null }
            if (plan == null || !plan.canDecode) {
                downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(previewLoading = false, previewPolicy = policy, error = "Preview dimensions unavailable; download is still available."))
                return null
            }
            val opts = BitmapFactory.Options().apply {
                inSampleSize = plan.sampleSize.coerceIn(1, Int.MAX_VALUE.toLong()).toInt()
                inPreferredConfig = Bitmap.Config.ARGB_8888
            }
            val bitmap = BitmapFactory.decodeByteArray(res.body, 0, res.body.size, opts)
            if (!isCurrent(g) || bitmap == null || bitmap.width <= 0 || bitmap.height <= 0 || bitmap.width.toLong() * bitmap.height > 4_194_304L) {
                bitmap?.recycle()
                downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(previewLoading = false, error = "Preview could not be decoded safely."))
                return null
            }
            downloadsByFileId[fileId]?.previewBitmap?.let { old -> if (old !== bitmap && !old.isRecycled) old.recycle() }
            downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(previewLoading = false, previewBitmap = bitmap, previewPolicy = policy))
            bitmap
        } catch (t: Exception) {
            if (t is CancellationException) throw t
            if (isCurrent(g)) {
                downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(previewLoading = false, error = messageFor(t, "Preview unavailable.")))
            }
            null
        }
    }

    fun downloadAttachment(fileId: String): File? {
        val info = fileInfosById[fileId] ?: return null
        if (!canDownloadFiles()) {
            downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(error = "File download is disabled on this server."))
            return null
        }
        val existing = downloadsByFileId[fileId]
        if (existing?.downloading == true) return null
        val g = generation
        val handle = AdvancedCallHandle()
        downloadHandles[fileId] = handle
        downloadsByFileId = downloadsByFileId + (fileId to (existing ?: AttachmentDownloadState(fileId)).copy(downloading = true, progress = 0, error = null, cancelled = false))
        return try {
            val expected = if (info.size > 0) info.size else 0L
            val maxB = minOf(info.size.takeIf { it > 0 } ?: MAX_DOWNLOAD_SIZE_BYTES, MAX_DOWNLOAD_SIZE_BYTES)
            val result = transport.downloadFile(
                fileId, info.name, expected, handle,
                { received, max ->
                    if (isCurrent(g) && downloadHandles[fileId] === handle && !handle.isCancelled) {
                        val pct = if (max > 0) ((received * 100L) / max).toInt().coerceIn(0, 99) else 0
                        downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(progress = pct))
                    }
                },
                maxBytes = maxB,
            )
            if (!isCurrent(g) || handle.isCancelled || downloadHandles[fileId] !== handle) {
                result.file.delete()
                return null
            }
            downloadHandles.remove(fileId, handle)
            tempCache.touch(result.file)
            downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(downloading = false, progress = 100, file = result.file, downloadedBytes = result.sizeBytes))
            result.file
        } catch (t: Throwable) {
            if (t is CancellationException) throw t
            downloadHandles.remove(fileId, handle)
            if (isCurrent(g)) {
                val msg = if (handle.isCancelled || isCancellation(t)) "Download cancelled." else messageFor(t, "Download failed.")
                downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(downloading = false, file = null, error = msg, cancelled = handle.isCancelled || isCancellation(t)))
            }
            null
        }
    }

    fun cancelDownload(fileId: String) {
        downloadHandles.remove(fileId)?.cancel()
        downloadsByFileId = downloadsByFileId + (fileId to (downloadsByFileId[fileId] ?: AttachmentDownloadState(fileId)).copy(downloading = false, cancelled = true, error = "Download cancelled."))
    }

    fun clearErrorMessages() {
        errorMessage = null
        permissionMessage = null
    }

    fun clearAccount() {
        synchronized(lock) {
            generation++
            transport.cancelAll()
            uploadHandles.values.forEach { it.cancel() }
            uploadHandles.clear()
            downloadHandles.values.forEach { it.cancel() }
            downloadHandles.clear()
            clearStateLocked()
            clearPreviewsLocked()
            tempCache.clear()
            followingByThread.clear()
            pendingReplyKey = null
            pendingReplySignature = null
            threadOpenSeq++
            searchSeq++
        }
    }

    fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
            generation++
            threadOpenSeq++
            searchSeq++
            transport.close()
            clearStateLocked()
            clearPreviewsLocked()
            followingByThread.clear()
            tempCache.clear()
        }
    }

    private fun clearPreviewsLocked() {
        downloadsByFileId.values.forEach { it.previewBitmap?.let { b -> if (!b.isRecycled) b.recycle() } }
    }

    private fun clearStateLocked() {
        capabilities = null
        unsupportedFeatures = emptySet()
        errorMessage = null
        permissionMessage = null
        followedThreads = emptyList()
        followedTotal = 0L
        followedPage = 0L
        followedHasMore = false
        followedLoading = false
        followedTeamId = null
        activeThreadId = null
        activeThreadTeamId = null
        activeThreadRoot = null
        activeThreadReplies = emptyList()
        activeThreadNextCursor = null
        activeThreadLoading = false
        activeThreadFollowing = false
        threadError = null
        replyDraft = ""
        replySending = false
        replyError = null
        replyClientMsgId = null
        searchQuery = ""
        searchResults = emptyList()
        searchHasMore = false
        searchPage = 0L
        searchPerPage = 50L
        searchLoading = false
        searchUnsupported = false
        searchError = null
        reactionsByPost = emptyMap()
        pinnedPosts = emptyList()
        pinnedHasMore = false
        pinnedChannelId = null
        pinnedLoading = false
        currentStatus = null
        pushPreference = "all"
        notifyPropsJson = "{}"
        notificationsLoading = false
        notificationError = null
        attachments = emptyList()
        readyAttachmentIds = emptyList()
        fileInfosById = emptyMap()
        downloadsByFileId = emptyMap()
    }

    private fun mergeThreads(existing: List<ThreadRecord>, incoming: List<ThreadRecord>): List<ThreadRecord> {
        val byId = LinkedHashMap<String, ThreadRecord>()
        existing.forEach { byId[it.id] = it }
        incoming.forEach { byId[it.id] = it }
        return byId.values.toList()
    }

    private fun boundedReactionsMap(map: Map<String, List<ReactionRecord>>): Map<String, List<ReactionRecord>> =
        if (map.size <= 200) map else map.entries.toList().takeLast(200).associate { it.key to it.value }

    private fun isCurrent(g: Long): Boolean = !closed && generation == g

    private fun checkStatus(res: HttpResult, feature: String? = null) {
        if (res.status in 200..299) return
        if (isUnsupportedApiError(res.status.toLong(), res.header("x-mm-compat"))) {
            throw AdvancedHttpException(res.status, "unsupported", feature)
        }
        throw AdvancedHttpException(res.status, res.header("x-mm-compat"), feature)
    }

    private fun messageFor(t: Throwable, fallback: String): String = when {
        t is AdvancedHttpException && t.status == 403 -> {
            val m = "Permission denied — you are not a member or lack permission for this action."
            permissionMessage = m
            m
        }
        t is AdvancedHttpException && (t.status == 501 || t.compatHeader.equals("unsupported", true)) -> {
            val feature = t.feature
            if (feature != null) {
                unsupportedFeatures = unsupportedFeatures + feature
                when (feature) {
                    "search" -> { searchUnsupported = true; searchHasMore = false }
                    "files" -> capabilities = capabilities?.copy(fileUpload = false, fileDownload = false)
                    "status" -> capabilities = capabilities?.copy(userStatuses = false)
                    "reactions" -> capabilities = capabilities?.copy(reactions = false)
                }
            }
            "This feature is unavailable on this server."
        }
        t is AdvancedHttpException && t.status == 401 -> "Session is no longer authorized — please sign in again."
        t is FfiException -> "Invalid request or unexpected server response."
        t is IOException -> if (isCancellation(t)) "Cancelled." else fallback
        else -> fallback
    }

    private fun isCancellation(t: Throwable): Boolean =
        t is java.io.InterruptedIOException || t.javaClass.simpleName.contains("Cancel", ignoreCase = true)

    companion object {
        val CURATED_REACTIONS: List<ReactionChoice> = listOf(
            ReactionChoice("👍 thumbsup", "thumbsup"),
            ReactionChoice("❤️ heart", "heart"),
            ReactionChoice("😄 smile", "smile"),
            ReactionChoice("🎉 tada", "tada"),
            ReactionChoice("👀 eyes", "eyes"),
            ReactionChoice("🚀 rocket", "rocket"),
            ReactionChoice("✅ check", "white_check_mark"),
            ReactionChoice("❌ x", "x"),
        )
        const val MAX_CACHED_THREAD_POSTS = 200
        const val MAX_SEARCH_RESULTS = 100
        const val MAX_FOLLOWED_THREADS = 100
        const val MAX_VISIBLE_REACTION_POSTS = 20
        const val MAX_FILES_PER_MESSAGE = 10
        const val MAX_ATTACHMENT_ITEMS = 10
        private const val MAX_PREVIEW_BYTES = 16 * 1024 * 1024
    }
}
