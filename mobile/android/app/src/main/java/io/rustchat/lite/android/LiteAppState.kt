package io.rustchat.lite.android
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.Closeable
import java.util.UUID
import uniffi.rustchat_lite_ffi.ChannelRecord
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiSessionMachine
import uniffi.rustchat_lite_ffi.FfiSyncEngine
import uniffi.rustchat_lite_ffi.WsEventRecord
import uniffi.rustchat_lite_ffi.canonicalServerOrigin
import uniffi.rustchat_lite_ffi.normalizeId

internal fun dmPeerUserId(ch: ChannelRecord, selfUserId: String): String? {
    if (ch.channelType != "D") return null
    val self = runCatching { normalizeId(selfUserId) }.getOrNull()
    val raw = ch.name.trim()
    val parts = when {
        raw.contains("__") -> raw.split("__")
        raw.startsWith("dm_") -> raw.removePrefix("dm_").split("_")
        else -> listOf(raw)
    }
    if (parts.any { it.isBlank() }) return null
    val ids = parts.map { runCatching { normalizeId(it) }.getOrNull() ?: return null }
    return ids.firstOrNull { it != self } ?: (if (self == null && ids.size == 1) ids[0] else null)
}

internal fun presenceLabel(status: String): String = when (status) {
    "online" -> "Online"
    "away" -> "Away"
    "dnd" -> "Do not disturb"
    "offline" -> "Offline"
    else -> displayText(status).replace('\n', ' ').replace('\t', ' ').trim().take(32).ifBlank { "Unknown" }
}

internal fun presenceDescription(status: String): String = "Presence: ${displayText(status).take(32)}"
// Synchronous HTTP methods block (callers use Dispatchers.IO); callbacks/snapshot loads check `!closed && msg === m`.
internal class LiteAppState(
    private val appContext: Context,
    private val machine: FfiSessionMachine = FfiSessionMachine(),
    private val allowInsecureLocal: Boolean = (appContext.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0,
    private val store: SecureSessionStore = SecureSessionStore(appContext),
    private val auth: AuthSessionController = AuthSessionController(appContext, machine = machine, store = store, allowInsecureLocal = allowInsecureLocal),
    private val pkce: PkceSessionClient = PkceSessionClient(appContext, machine = machine, store = store, allowInsecureLocal = allowInsecureLocal),
    private val msgTransport: MessagingTransport = OkHttpMessagingTransport(),
) : Closeable {
    var screen by mutableStateOf("login"); var busy by mutableStateOf(false); var serverInput by mutableStateOf("")
    var username by mutableStateOf(""); var currentUserId by mutableStateOf(""); var statusBanner by mutableStateOf<String?>(null)
    var offlineNotice by mutableStateOf<String?>(null); var offline by mutableStateOf(false); var hasOfflineSavedSession by mutableStateOf(false)
    var ssoInFlight by mutableStateOf(false); var activeChannelName by mutableStateOf(""); var hasMore by mutableStateOf(false)
    var channels by mutableStateOf<List<ChannelRecord>>(emptyList()); var unreadByChannel by mutableStateOf<Map<String, Int>>(emptyMap()); var messages by mutableStateOf<List<MessageItem>>(emptyList())
    var presenceByUser by mutableStateOf<Map<String, String>>(emptyMap()); var mentionsByChannel by mutableStateOf<Map<String, Int>>(emptyMap())
    var teamMentionsByTeam by mutableStateOf<Map<String, Long>>(emptyMap()); var teamMentionTotal by mutableStateOf(0); var activeDmPeerId by mutableStateOf<String?>(null)
    var workspaceReady by mutableStateOf(false); private set
    val pendingPushTargetRef = mutableStateOf<String?>(null)
    internal var sessionEndingListener: ((StoredSession?) -> Unit)? = null
    private var workspaceStorageKey: String? = null
    @Volatile var activeChannelId: String? = null
    private val lock = Any()
    private var unreadEpoch = 0L
    private var pendingFileSendKey: String? = null
    private var pendingFileSendSignature: String? = null
    @Volatile internal var msg: MessagingController? = null; private set
    var advanced by mutableStateOf<AdvancedMessagingController?>(null); private set
    @Volatile private var bridge: ForegroundWsSync? = null
    @Volatile private var closed = false
    private var foreground = true; private var ssoThread: Thread? = null
    fun loginPassword(server: String, loginId: String, password: String) {
        synchronized(lock) { if (busy || closed) return; busy = true }; statusBanner = null; offlineNotice = null; serverInput = server.trim()
        pendingPushTargetRef.value = null
        val prevActive = runCatching { store.active() }.getOrNull()
        try {
            val r = auth.loginPassword(server, loginId, password)
            if (prevActive != null && prevActive.storageKey != r.storageKey) {
                try { sessionEndingListener?.invoke(prevActive) } catch (_: Exception) {}
            }
            startWorkspace(r.storageKey, r.userId, r.username)
        }
        catch (e: AuthSessionException) { if (!closed) { statusBanner = "Sign-in failed: ${e.kind}"; offline = e.kind == "network" } }
        catch (_: Exception) { if (!closed) statusBanner = "Sign-in failed: error" }
        finally { busy = false }
    }
    fun tryRestore() {
        synchronized(lock) { if (busy || closed) return; busy = true }
        val priorStored = runCatching { store.active() }.getOrNull()
        try {
            when (val r = auth.restore()) {
                is RestoreOutcome.Restored -> startWorkspace(r.storageKey, r.userId, r.username)
                RestoreOutcome.OfflineCredentialsKept -> { offline = true; hasOfflineSavedSession = true; statusBanner = "Server unreachable — credentials kept on device" }
                RestoreOutcome.None -> {
                    // Covers both unauthenticated and 401-rejected restore (token wiped inside auth.restore,
                    // so pass the pre-restore session snapshot to listener outside any lock).
                    try { sessionEndingListener?.invoke(priorStored) } catch (_: Exception) {}
                    pendingPushTargetRef.value = null
                    hasOfflineSavedSession = false; if (msg == null) screen = "login"
                }
            }
        } catch (_: Exception) { if (!closed) { pendingPushTargetRef.value = null; statusBanner = "Restore failed: error" } } finally { busy = false }
    }
    internal fun startWorkspace(storageKey: String, userId: String, name: String) {
        val prevStorageKey = synchronized(lock) { workspaceStorageKey }
        if (prevStorageKey != null && prevStorageKey != storageKey) {
            val prevSession = runCatching { store.load(prevStorageKey) }.getOrNull()
            try { sessionEndingListener?.invoke(prevSession) } catch (_: Exception) {}
            pendingPushTargetRef.value = null
        }
        workspaceReady = false
        val origin = canonicalServerOrigin(store.load(storageKey)?.origin ?: serverInput, allowInsecureLocal)
        val m = MessagingController(origin, { store.load(storageKey)?.token }, transport = msgTransport, selfUserId = userId)
        val callbacks = object : ForegroundWsSync.Callbacks {
            override fun onEvents(events: List<WsEventRecord>) {
                if (closed || msg !== m) return
                for (e in events) {
                    if (e.kind == "posted" || e.kind == "post_edited" || e.kind == "post_deleted") e.post?.let { p -> if (!closed && msg === m) { m.applyIncomingPost(p); if (activeChannelId == p.channelId) messages = m.snapshotMessages(p.channelId) } }
                    if (e.kind == "posted") e.post?.let { p -> if (!closed && msg === m && p.channelId != activeChannelId && p.userId != currentUserId) synchronized(lock) { unreadByChannel = unreadByChannel + (p.channelId to ((unreadByChannel[p.channelId] ?: 0) + 1)) } }
                    if (e.kind == "channel_viewed") e.channelId?.let { cid -> if (!closed && msg === m && (e.userId == null || e.userId == currentUserId)) { m.clearChannelMention(cid); synchronized(lock) { if (!closed && msg === m) { unreadByChannel = unreadByChannel - cid; mentionsByChannel = mentionsByChannel - cid } } } }
                    if (e.kind == "status_change") e.userId?.let { uid -> e.status?.let { s -> if (!closed && msg === m && m.applyStatusUpdate(uid, s)) synchronized(lock) { if (!closed && msg === m) presenceByUser = m.snapshotPresence() } } }
                    if (e.kind == "post_unread") e.channelId?.let { cid ->
                        val counts = if (!closed && msg === m) m.applyPostUnread(cid, e.msgCount, e.mentionCount) else null
                        if (counts != null) synchronized(lock) { if (!closed && msg === m) { mentionsByChannel = m.snapshotMentions(); unreadByChannel = (unreadByChannel - cid) + (if (counts.first > 0) mapOf(cid to counts.first) else emptyMap()) } }
                    }
                }
            }
            override fun onAuthRequired() = handleRemoteSessionEnded(m)
            override fun onPhaseChanged(phase: String) { if (phase == "connected" && !closed && msg === m) offline = false }
        }
        val b = ForegroundWsSync(origin, { store.load(storageKey)?.token }, FfiSyncEngine(origin, userId, allowInsecureLocal), callbacks, {
            val ch = activeChannelId
            val page = if (ch != null && !closed && msg === m) try { m.loadChannelPage(ch, null, 60) } catch (_: Exception) { null } else null
            val list = try { if (!closed && msg === m) m.listChannels() else null } catch (_: Exception) { null }
            if (!closed && msg === m) {
                if (ch != null && page != null && activeChannelId == ch) { messages = m.snapshotMessages(ch); hasMore = m.hasMore(ch) }
                if (list != null) { channels = list; refreshUnreadAndPresence(m, list) }
            }
        }, allowInsecureLocal)
        val adv = AdvancedMessagingController(appContext.cacheDir, origin, { store.load(storageKey)?.token }, userId, allowInsecureLocal)
        val prev: ForegroundWsSync?
        val prevAdv: AdvancedMessagingController?
        synchronized(lock) {
            if (closed) { prev = b; prevAdv = null } else {
                unreadEpoch++
                prev = bridge; prevAdv = advanced; bridge = b; msg = m; advanced = adv; activeChannelId = null; currentUserId = userId
                pendingFileSendKey = null; pendingFileSendSignature = null
                username = name; serverInput = origin; channels = emptyList(); messages = emptyList(); unreadByChannel = emptyMap()
                presenceByUser = emptyMap(); mentionsByChannel = emptyMap(); teamMentionsByTeam = emptyMap(); teamMentionTotal = 0; activeDmPeerId = null
                offline = false; offlineNotice = null; statusBanner = null; hasOfflineSavedSession = false; ssoInFlight = false; screen = "channels"
            }
        }
        stopBridge(prev)
        if (closed) adv.close() else if (prevAdv !== adv) prevAdv?.close()
        synchronized(lock) { if (!closed) workspaceStorageKey = storageKey }
        val fg = synchronized(lock) { if (closed || bridge !== b) null else foreground }
        if (fg == false) b.setForeground(false) else if (fg == true) b.startForeground(); if (fg != null) loadChannels()
    }
    fun loadChannels() { val m = msg ?: return
        try { val list = m.listChannels(); if (!closed && msg === m) { channels = list; workspaceReady = true; offline = false; statusBanner = null; refreshUnreadAndPresence(m, list) } }
        catch (e: MessagingException) { msgFailure(m, e, "Channels load failed: ${e.kind}") }
        catch (_: Exception) { if (!closed && msg === m) statusBanner = "Channels load failed" } }
    // Best-effort status/mention fetch: failures leave prior values and never fail channel loads. Caller runs on Dispatchers.IO.
    private fun refreshUnreadAndPresence(m: MessagingController, list: List<ChannelRecord>) {
        val epoch = synchronized(lock) { unreadEpoch }
        try {
            val tm = m.fetchTeamUnreads()
            val (cm, fetchedTeams) = m.fetchChannelMentionsWithTeams(list.map { it.teamId })
            synchronized(lock) {
                if (!closed && msg === m && epoch == unreadEpoch) {
                    teamMentionsByTeam = tm; teamMentionTotal = tm.values.fold(0L) { acc, v -> (acc + v).coerceAtMost(MessagingController.MAX_COUNT.toLong()) }.toInt()
                    val active = activeChannelId
                    val fetchedChannelIds = list.filter { ch -> ch.teamId.isNotBlank() && runCatching { normalizeId(ch.teamId) }.getOrNull() in fetchedTeams }.mapTo(HashSet()) { it.id }
                    val nextMentions = mentionsByChannel.filterKeys { it !in fetchedChannelIds }.toMutableMap()
                    val nextUnread = unreadByChannel.filterKeys { it !in fetchedChannelIds || it == active }.toMutableMap()
                    for ((cid, u) in cm) {
                        if (u.mentionCount > 0) nextMentions[cid] = u.mentionCount
                        if (cid != active && u.msgCount > 0) nextUnread[cid] = u.msgCount
                    }
                    mentionsByChannel = nextMentions
                    unreadByChannel = nextUnread.entries.take(MessagingController.MAX_TRACKED_CHANNELS).associate { it.key to it.value }
                }
            }
        } catch (e: MessagingException) { if (e.kind == "unauthorized") { msgFailure(m, e, ""); return } }
          catch (_: Exception) {}
        try {
            val senders = activeChannelId?.let { m.snapshotMessages(it).map { p -> p.senderId } }.orEmpty()
            val ids = (list.mapNotNull { dmPeerUserId(it, currentUserId) } + senders).distinct().take(MessagingController.MAX_STATUS_BATCH)
            m.fetchStatuses(ids)
            if (!closed && msg === m) presenceByUser = m.snapshotPresence()
        } catch (e: MessagingException) { if (e.kind == "unauthorized") msgFailure(m, e, "") }
          catch (_: Exception) {}
    }
    fun openChannel(ch: ChannelRecord) {
        val m = msg ?: return
        if (activeChannelId != ch.id) advanced?.clearComposerAttachments()
        advanced?.clearErrorMessages()
        activeChannelId = ch.id; activeChannelName = displayText(ch.displayName.ifBlank { ch.name }); activeDmPeerId = dmPeerUserId(ch, currentUserId)
        try {
            val page = m.loadChannelPage(ch.id, null, 60)
            if (!closed && msg === m && activeChannelId == ch.id) {
                messages = page; hasMore = m.hasMore(ch.id); screen = "messages"; offline = false; statusBanner = null
                m.clearChannelMention(ch.id)
                synchronized(lock) { unreadEpoch++; unreadByChannel = unreadByChannel - ch.id; mentionsByChannel = mentionsByChannel - ch.id }
            }
            try { m.markViewed(ch.id, ch.teamId) } catch (_: Exception) {}
            if (ch.teamId.isNotBlank()) try {
                val tm = m.fetchTeamUnreads()
                if (!closed && msg === m) { teamMentionsByTeam = tm; teamMentionTotal = tm.values.fold(0L) { acc, v -> (acc + v).coerceAtMost(MessagingController.MAX_COUNT.toLong()) }.toInt() }
            } catch (_: Exception) {}
            try {
                val ids = (listOfNotNull(activeDmPeerId) + page.map { it.senderId }).distinct().take(MessagingController.MAX_STATUS_BATCH)
                m.fetchStatuses(ids)
                if (!closed && msg === m && activeChannelId == ch.id) presenceByUser = m.snapshotPresence()
            } catch (e: MessagingException) { if (e.kind == "unauthorized") msgFailure(m, e, "") } catch (_: Exception) {}
        } catch (e: MessagingException) { msgFailure(m, e, "Messages load failed: ${e.kind}") }
          catch (_: Exception) { if (!closed && msg === m && activeChannelId == ch.id) statusBanner = "Messages load failed" }
    }
    private fun msgFailure(m: MessagingController, e: Throwable, banner: String) { if (closed || msg !== m) return
        if ((e as? MessagingException)?.kind == "unauthorized") handleRemoteSessionEnded(m) else { offline = (e as? MessagingException)?.kind == "network"; statusBanner = banner } }
    fun loadOlder() { val m = msg ?: return; val ch = activeChannelId ?: return; val before = m.oldestCursor(ch) ?: return
        try { val page = m.loadChannelPage(ch, before, 60); if (!closed && msg === m && activeChannelId == ch) { messages = page; hasMore = m.hasMore(ch) } }
        catch (e: Exception) { msgFailure(m, e, "Older messages unavailable") } }
    fun send(text: String, fileIds: List<String> = emptyList()): Boolean {
        val m = msg ?: return false; val ch = activeChannelId ?: return false; if (text.isBlank() && fileIds.isEmpty()) return false
        if (fileIds.isNotEmpty()) {
            val cross = fileIds.any { fid -> advanced?.fileInfosById?.get(fid)?.channelId?.let { it != ch } == true }
            if (cross) {
                if (!closed && msg === m) statusBanner = "Attachment belongs to another channel — remove it before sending."
                return false
            }
        }
        val sig = "$ch\n$text\n${fileIds.sorted().joinToString(",")}"
        val key = if (pendingFileSendSignature == sig && pendingFileSendKey != null) pendingFileSendKey!!
            else UUID.randomUUID().toString().also { pendingFileSendKey = it; pendingFileSendSignature = sig }
        var sent = false
        try {
            if (fileIds.isEmpty()) m.sendMessage(ch, text) else m.sendMessageWithFiles(ch, text, fileIds, key)
            sent = true
            if (fileIds.isNotEmpty()) { pendingFileSendKey = null; pendingFileSendSignature = null }
            if (!closed && msg === m && activeChannelId == ch) statusBanner = null
        } catch (e: Exception) {
            msgFailure(m, e, if (fileIds.isEmpty()) "Send failed — retry available if listed" else "Send failed — tap Send to retry with same message ID")
        }
        if (!closed && msg === m && activeChannelId == ch) messages = m.snapshotMessages(ch)
        return sent
    }
    fun retry(item: MessageItem) { val m = msg ?: return
        item.clientMsgId?.let { k -> try { m.retryMessage(k) } catch (e: Exception) { msgFailure(m, e, "Retry failed — message still unsent") } }; if (!closed && msg === m && activeChannelId == item.channelId) messages = m.snapshotMessages(item.channelId) }
    fun edit(item: MessageItem, newText: String) { val m = msg ?: return
        if (!item.id.startsWith("pending:")) try { m.editMessage(item.id, newText) } catch (e: Exception) { msgFailure(m, e, "Edit failed") }; if (!closed && msg === m && activeChannelId == item.channelId) messages = m.snapshotMessages(item.channelId) }
    fun delete(item: MessageItem) { val m = msg ?: return
        if (!item.id.startsWith("pending:")) try { m.deleteMessage(item.id) } catch (e: Exception) { msgFailure(m, e, "Delete failed") }; if (!closed && msg === m && activeChannelId == item.channelId) messages = m.snapshotMessages(item.channelId) }
    fun backToChannels() { if (!closed) { synchronized(lock) { activeChannelId = null; activeDmPeerId = null; unreadEpoch++ }; advanced?.clearComposerAttachments(); advanced?.clearErrorMessages(); screen = "channels"; loadChannels() } }
    fun logout() {
        synchronized(lock) { if (busy || closed) return; busy = true }
        try {
            val b: ForegroundWsSync?; val adv: AdvancedMessagingController?
            synchronized(lock) { unreadEpoch++; b = bridge; bridge = null; msg = null; adv = advanced; advanced = null; pendingFileSendKey = null; pendingFileSendSignature = null }
            stopBridge(b)
            adv?.close()
            val oldSession = runCatching { store.active() }.getOrNull()
            try { sessionEndingListener?.invoke(oldSession) } catch (_: Exception) {}
            workspaceStorageKey = null; workspaceReady = false; pendingPushTargetRef.value = null
            val res = try { auth.logout() } catch (_: Exception) { LogoutResult(true, false) }
            synchronized(lock) {
                if (closed) return
                activeChannelId = null; hasOfflineSavedSession = false; ssoInFlight = false; offline = false; currentUserId = ""
                channels = emptyList(); messages = emptyList(); unreadByChannel = emptyMap()
                presenceByUser = emptyMap(); mentionsByChannel = emptyMap(); teamMentionsByTeam = emptyMap(); teamMentionTotal = 0; activeDmPeerId = null
                screen = "login"; statusBanner = null; offlineNotice =
                    if (res.serverRevocationConfirmed) null else "Signed out locally — server session could not be revoked (offline or unreachable)."
            }
        } finally { busy = false }
    }
    internal fun handleRemoteSessionEnded(expected: MessagingController? = null) {
        synchronized(lock) { if (screen == "login" || closed || (expected != null && msg !== expected)) return }
        val oldSession = runCatching { store.active() }.getOrNull()
        val listener = sessionEndingListener
        try { auth.onHttpUnauthorized() } catch (_: Exception) {}
        val b: ForegroundWsSync?; val adv: AdvancedMessagingController?
        synchronized(lock) {
            if (screen == "login" || closed || (expected != null && msg !== expected)) return
            unreadEpoch++
            b = bridge; bridge = null; msg = null; adv = advanced; advanced = null; activeChannelId = null; currentUserId = ""; hasOfflineSavedSession = false
            pendingFileSendKey = null; pendingFileSendSignature = null
            channels = emptyList(); messages = emptyList(); unreadByChannel = emptyMap()
            presenceByUser = emptyMap(); mentionsByChannel = emptyMap(); teamMentionsByTeam = emptyMap(); teamMentionTotal = 0; activeDmPeerId = null
            offline = false; offlineNotice = null; ssoInFlight = false
            screen = "login"; statusBanner = "Session ended or revoked — please sign in again."
            workspaceStorageKey = null; workspaceReady = false; pendingPushTargetRef.value = null
        }
        stopBridge(b)
        adv?.close()
        if (listener != null) {
            Thread {
                try { listener.invoke(oldSession) } catch (_: Exception) {}
            }.apply { isDaemon = true; start() }
        }
    }
    fun beginSsoBrowserIntent(providerKey: String = "oidc"): Intent? = try {
        if (closed) throw PkceClientException("closed")
        pendingPushTargetRef.value = null
        OAuthCallbackBus.clear(); statusBanner = null
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(pkce.begin(serverInput, providerKey)))
        ssoInFlight = true; intent
    } catch (e: FfiException) { statusBanner = "SSO unavailable: invalid server origin"; null }
      catch (_: Exception) { if (!closed) statusBanner = "SSO unavailable"; null }
    fun watchSsoCallback() {
        if (!ssoInFlight || closed) return
        val t = Thread {
            val deadline = System.currentTimeMillis() + 120_000; var url: String? = null
            while (!closed && url == null && System.currentTimeMillis() < deadline) {
                try { url = OAuthCallbackBus.take(2) } catch (_: InterruptedException) { if (closed) return@Thread }
            }
            if (!closed && url != null) handleSsoRedirect(url)
            else if (!closed) synchronized(lock) { if (ssoThread === Thread.currentThread()) { ssoInFlight = false; if (msg == null) statusBanner = "SSO sign-in timed out" } }
        }
        t.isDaemon = true
        synchronized(lock) { if (closed) return; ssoThread?.interrupt(); ssoThread = t }
        t.start()
    }
    fun handleSsoRedirect(redirectUrl: String) {
        if (closed) return
        val prevActive = runCatching { store.active() }.getOrNull()
        try {
            val r = pkce.handleRedirect(redirectUrl)
            if (closed) { try { pkce.logout() } catch (_: Exception) {}; return }
            val gNow = machine.snapshot().generation
            val restored = runCatching { auth.restore() }.getOrNull() as? RestoreOutcome.Restored
            val targetKey = restored?.storageKey ?: r.storageKey
            if (prevActive != null && prevActive.storageKey != targetKey) {
                try { sessionEndingListener?.invoke(prevActive) } catch (_: Exception) {}
            }
            if (!closed && machine.isGenerationCurrent(gNow) && machine.snapshot().phase == "active") startWorkspace(targetKey, restored?.userId ?: r.userId, restored?.username ?: r.username)
        } catch (e: PkceClientException) { ssoInFlight = false; if (!closed) statusBanner = "SSO sign-in failed: ${e.kind}" }
          catch (_: Exception) { ssoInFlight = false; if (!closed) statusBanner = "SSO sign-in failed" }
    }
    fun setForeground(foreground: Boolean) { val b = synchronized(lock) { this.foreground = foreground; if (closed) null else bridge }; b?.setForeground(foreground) }
    private fun stopBridge(b: ForegroundWsSync?) { try { b?.close() } catch (_: Exception) {} }
    override fun close() { val b: ForegroundWsSync?; val adv: AdvancedMessagingController?; synchronized(lock) { if (closed) return; closed = true; unreadEpoch++; b = bridge; bridge = null; msg = null; adv = advanced; advanced = null; ssoThread?.interrupt(); ssoThread = null }
        stopBridge(b)
        adv?.close()
    }
}
