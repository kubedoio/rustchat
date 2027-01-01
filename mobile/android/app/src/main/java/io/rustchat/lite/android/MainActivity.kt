package io.rustchat.lite.android

import androidx.activity.compose.BackHandler
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextOverflow
import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

class MainActivity : ComponentActivity() {
    private var appState: LiteAppState? = null
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val state = LiteAppState(applicationContext)
        state.sessionEndingListener = { old ->
            runCatching { LitePushRuntime.get(applicationContext).onSessionEnding(old) }
        }
        LitePushRuntime.clearPendingTargetInUi = { state.pendingPushTargetRef.value = null }
        appState = state
        handlePushIntent(intent, state)
        setContent {
            val dark = androidx.compose.foundation.isSystemInDarkTheme()
            MaterialTheme(colorScheme = if (dark) darkColorScheme(primary = Color(0xFF91CEFF), surface = Color(0xFF111820))
                else lightColorScheme(primary = Color(0xFF095F98), surface = Color.White, onSurface = Color(0xFF152331))) {
                Scaffold(contentWindowInsets = WindowInsets.safeDrawing) { padding ->
                    Box(Modifier.padding(padding).consumeWindowInsets(padding)) { LiteRootApp(state) }
                }
            }
        }
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        appState?.let { handlePushIntent(intent, it) }
    }
    private fun handlePushIntent(incoming: Intent?, state: LiteAppState) {
        consumePushTargetExtra(incoming)?.let { state.pendingPushTargetRef.value = it }
    }
    override fun onStart() { super.onStart(); appState?.setForeground(true) }
    override fun onStop() { appState?.setForeground(false); super.onStop() }
    override fun onDestroy() {
        appState?.let {
            it.sessionEndingListener = null
            LitePushRuntime.clearPendingTargetInUi = null
            it.close()
        }
        appState = null
        super.onDestroy()
    }
}

internal fun consumePushTargetExtra(incoming: Intent?): String? = runCatching {
    if (incoming == null || !incoming.hasExtra(PUSH_TARGET_EXTRA)) return@runCatching null
    val value = incoming.getStringExtra(PUSH_TARGET_EXTRA)
    incoming.removeExtra(PUSH_TARGET_EXTRA)
    value
}.getOrNull()

@Composable
private fun quickNavMod(tag: String, description: String): Modifier = Modifier
    .sizeIn(minWidth = 48.dp, minHeight = 48.dp)
    .semantics(mergeDescendants = true) { this.testTag = tag; contentDescription = description }

@Composable
private fun ToolbarMenu(chat: Boolean, state: LiteAppState, open: (String) -> Unit, logout: () -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { expanded = true }, modifier = quickNavMod("account-menu", if (chat) "Conversation options" else "Account")) {
            Text(if (chat) "⋮" else state.username.take(1).uppercase().ifBlank { "☰" }, style = MaterialTheme.typography.titleLarge)
        }
        DropdownMenu(expanded, { expanded = false }) {
            if (!chat) Text(state.username, Modifier.padding(16.dp), style = MaterialTheme.typography.titleMedium)
            if (chat) DropdownMenuItem({ Text("Pinned messages") }, { expanded = false; open("pinned") }, Modifier.testTag("nav-pinned"))
            DropdownMenuItem({ Text("Status & notifications") }, { expanded = false; open("notifications") }, Modifier.testTag("nav-notifications"))
            if (!chat) DropdownMenuItem({ Text("Sign out") }, { expanded = false; logout() }, Modifier.testTag("logout-button"), enabled = !state.busy)
        }
    }
}

@Composable
internal fun LiteRootApp(state: LiteAppState) {
    val view = LocalView.current
    LaunchedEffect(view) {
        // This records submission to Android's render pipeline, not guaranteed panel visibility.
        // Android exposes no display timestamp here; compare startup budgets per platform.
        view.viewTreeObserver.registerFrameCommitCallback {
            LiteStartupMarkers.firstInteractive()
        }
    }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val runIo: (suspend () -> Unit) -> Unit = { work -> scope.launch { withContext(Dispatchers.IO) { work() } } }
    var restoredOnce by remember(state) { mutableStateOf(state.screen != "login") }
    LaunchedEffect(state) { if (!restoredOnce) { restoredOnce = true; withContext(Dispatchers.IO) { state.tryRestore() } } }
    var loginUser by rememberSaveable { mutableStateOf("") }
    var loginPass by remember { mutableStateOf("") }
    val homeScroll = rememberLazyListState()
    var composer by remember(state.activeChannelId, state.advanced) { mutableStateOf("") }
    var advancedMode by remember(state) { mutableStateOf<String?>(null) }
    var advancedReturnMode by remember(state) { mutableStateOf<String?>(null) }
    var advancedTeamId by remember(state) { mutableStateOf("") }
    val activeTeamId = state.channels.firstOrNull { it.id == state.activeChannelId && it.teamId.isNotBlank() }?.teamId
        ?: state.channels.firstOrNull { it.teamId.isNotBlank() }?.teamId.orEmpty()
    val adv = state.advanced
    LaunchedEffect(state.screen, adv) {
        if (state.screen == "login") advancedMode = null
        if (adv != null && state.screen != "login" && adv.capabilities == null) withContext(Dispatchers.IO) { adv.loadCapabilities() }
    }
    val openAdvancedThread: (String, String) -> Unit = { rootId, team ->
        if (adv != null) {
            adv.clearErrorMessages()
            advancedTeamId = team
            if (advancedMode != "thread") advancedReturnMode = advancedMode
            advancedMode = "thread"
            runIo { adv.openThread(rootId, team) }
        }
    }
    val pushCoordinator = remember(context) { LitePushRuntime.get(context) }
    LaunchedEffect(state, state.workspaceReady, state.currentUserId, state.serverInput) {
        if (state.screen != "login" && state.workspaceReady) {
            withContext(Dispatchers.IO) { runCatching { pushCoordinator.syncRegistration() } }
        }
    }
    val pushTransport = remember(context) { LitePushRuntime.transport(context) }
    val pushRouter = remember(state, pushCoordinator, pushTransport) {
        PushTargetRouter(
            transport = pushTransport,
            sessionProvider = { runCatching { SecureSessionStore(context).active() }.getOrNull() },
            workspaceContext = { if (state.screen != "login" && state.serverInput.isNotBlank()) Pair(state.serverInput, state.currentUserId) else null },
            dedup = pushCoordinator.dedup,
            onOpenChannel = {},
            onOpenThread = { _, _ -> },
            onFallback = {},
        )
    }
    // Stable lifetime key: clearing pendingPushTargetRef inside never cancels this collector.
    // Sequential collect serializes concurrent taps without cancelling an in-flight route.
    LaunchedEffect(state, pushRouter) {
        snapshotFlow { state.pendingPushTargetRef.value }.filterNotNull().collect { ref ->
            if (state.pendingPushTargetRef.value == ref) state.pendingPushTargetRef.value = null
            val ready = withTimeoutOrNull(60_000L) {
                snapshotFlow { state.screen != "login" && state.workspaceReady }.first { it }
            }
            if (ready == null || state.screen == "login" || !state.workspaceReady) return@collect
            val outcome = withContext(Dispatchers.IO) {
                runCatching { pushRouter.routeResult(ref, state.channels) }.getOrDefault(PushRouteResult.Fallback(PUSH_FALLBACK_BANNER))
            }
            when (outcome) {
                is PushRouteResult.Ignored -> Unit
                is PushRouteResult.Fallback -> {
                    advancedMode = null; advancedReturnMode = null
                    if (state.screen != "login") {
                        withContext(Dispatchers.IO) { runCatching { state.backToChannels() } }
                        if (outcome.banner != null && state.screen != "login") state.statusBanner = outcome.banner
                    }
                }
                is PushRouteResult.Opened -> {
                    if (state.screen == "login" || !state.workspaceReady) return@collect
                    advancedMode = null; advancedReturnMode = null
                    withContext(Dispatchers.IO) { runCatching { state.openChannel(outcome.channel) } }
                    val postId = outcome.postId
                    val advCtl = state.advanced
                    if (postId != null && advCtl != null && state.screen == "messages" && state.activeChannelId == outcome.channel.id) {
                        val team = outcome.teamId.ifBlank { outcome.channel.teamId }
                        advancedTeamId = team
                        advancedReturnMode = null
                        advancedMode = "thread"
                        withContext(Dispatchers.IO) { runCatching { advCtl.openThread(postId, team) } }
                    }
                }
            }
        }
    }

    val openPanel: (String) -> Unit = {
        adv?.clearErrorMessages()
        advancedTeamId = activeTeamId
        advancedReturnMode = null
        advancedMode = it
    }
    BackHandler(enabled = advancedMode != null || state.screen == "messages") {
        if (advancedMode != null) {
            adv?.clearErrorMessages()
            advancedMode = if (advancedMode == "thread") advancedReturnMode else null
        } else runIo { state.backToChannels() }
    }
    if (adv != null && advancedMode != null && state.screen != "login") {
        AdvancedPanelScreen(
            mode = advancedMode ?: "threads",
            controller = adv,
            teamId = advancedTeamId.ifBlank { activeTeamId },
            channelId = state.activeChannelId,
            onBack = {
                adv.clearErrorMessages()
                advancedMode = if (advancedMode == "thread") advancedReturnMode else null
                if (advancedMode == "thread") advancedMode = null
            },
            onOpenThread = openAdvancedThread,
            modifier = Modifier.fillMaxSize().padding(8.dp),
            pushCoordinator = pushCoordinator,
        )
        return
    }

    when (state.screen) {
        "channels" -> Column(Modifier.fillMaxSize().padding(12.dp)) {
            if (state.offline) Text("Offline — reconnecting", modifier = Modifier.testTag("channels-offline"))
            state.statusBanner?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text("RustChat", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                if (state.teamMentionTotal > 0) Text(
                    "@${state.teamMentionTotal}",
                    modifier = Modifier.testTag("team-mentions-badge").padding(horizontal = 4.dp).semantics { contentDescription = "${state.teamMentionTotal} mentions in teams" },
                )
                TextButton({ openPanel("search") }, Modifier.testTag("nav-search"), enabled = activeTeamId.isNotBlank()) { Text("Search") }
                ToolbarMenu(false, state, openPanel) { runIo { state.logout() } }
            }
            TextButton({ openPanel("threads") }, Modifier.fillMaxWidth().testTag("nav-threads"), enabled = activeTeamId.isNotBlank()) { Text("Threads", Modifier.weight(1f)); Text("›") }
            ChannelListScreen(
                listState = homeScroll, channels = state.channels, unreadByChannel = state.unreadByChannel,
                onSelect = { ch -> runIo { state.openChannel(ch) } }, modifier = Modifier.weight(1f),
                mentionsByChannel = state.mentionsByChannel, presenceByUser = state.presenceByUser, selfUserId = state.currentUserId,
            )
        }
        "messages" -> Column(Modifier.fillMaxSize().padding(horizontal = 8.dp, vertical = 4.dp)) {
            val advBanner = adv?.errorMessage ?: adv?.permissionMessage
            if (advBanner != null) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(displayText(advBanner), color = MaterialTheme.colorScheme.error, modifier = Modifier.weight(1f).testTag("main-advanced-error-banner"))
                    Button(
                        onClick = { adv?.clearErrorMessages() },
                        modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp).testTag("main-advanced-error-dismiss"),
                    ) { Text("Dismiss") }
                }
            }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                IconButton({ runIo { state.backToChannels() } }, quickNavMod("back-button", "Back")) { Text("←", style = MaterialTheme.typography.titleLarge) }
                Column(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                    Text(state.activeChannelName, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                    val peerStatus = state.activeDmPeerId?.let { state.presenceByUser[it] }
                    if (peerStatus != null) Text(
                        presenceLabel(peerStatus), style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("header-presence").semantics { contentDescription = presenceDescription(peerStatus) },
                    )
                }
                ToolbarMenu(true, state, openPanel) {}
            }
            val activeChannel = state.channels.firstOrNull { it.id == state.activeChannelId }
            MessagesScreen(
                messages = state.messages, hasMore = state.hasMore, offline = state.offline, errorText = state.statusBanner,
                input = composer, onInputChange = { composer = it },
                onSend = {
                    val t = composer
                    val ready = adv?.readyAttachmentIds.orEmpty()
                    runIo {
                        if (state.send(t, ready)) {
                            withContext(Dispatchers.Main) { if (composer == t) composer = "" }
                            if (ready.isNotEmpty()) adv?.consumeSpecificReadyFiles(ready)
                        }
                    }
                },
                onLoadOlder = { runIo { state.loadOlder() } }, onRetry = { runIo { state.retry(it) } },
                onEdit = { m, t -> runIo { state.edit(m, t) } }, onDelete = { runIo { state.delete(it) } },
                modifier = Modifier.weight(1f), selfUserId = state.currentUserId,
                sendEnabled = (composer.isNotBlank() || adv?.readyAttachmentIds?.isNotEmpty() == true) && composer.length <= 4000,
                senderNames = remember(state.channels, state.currentUserId) {
                    state.channels.mapNotNull { ch -> dmPeerUserId(ch, state.currentUserId)?.let { it to displayText(ch.displayName) } }.toMap()
                },
                attach = { if (adv != null && activeChannel != null) AttachmentComposerControls(adv, activeChannel.id, pickerOnly = true) },
                messageFooter = { item, expanded, dismiss, ownActions ->
                    if (adv != null) {
                        AdvancedMessageActions(
                            controller = adv,
                            postId = item.id, expanded = expanded, dismiss = dismiss, ownActions = ownActions,
                            rootId = item.rootId,
                            fileIds = item.fileIds,
                            teamId = activeChannel?.teamId ?: activeTeamId,
                            isPinned = item.isPinned,
                            onOpenThread = openAdvancedThread,
                            onPinChanged = { updated ->
                                state.msg?.applyIncomingPost(updated)
                                if (state.activeChannelId == item.channelId) state.messages = state.msg?.snapshotMessages(item.channelId).orEmpty()
                            },
                        )
                    }
                },
                bottomContent = {
                    if (adv != null && activeChannel != null && adv.attachments.isNotEmpty()) {
                        Column(Modifier.heightIn(max = 132.dp).verticalScroll(rememberScrollState())) {
                            AttachmentComposerControls(adv, activeChannel.id, itemsOnly = true)
                        }
                    }
                },
            )
        }
        else -> Column(
            modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp), verticalArrangement = Arrangement.Center,
        ) {
            Text("RustChat Lite", style = MaterialTheme.typography.headlineMedium)
            Spacer(modifier = Modifier.height(16.dp))
            OutlinedTextField(
                value = state.serverInput, onValueChange = { state.serverInput = it },
                label = { Text("Server URL (https://...)") }, singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("server-input"),
            )
            Spacer(modifier = Modifier.height(8.dp))
            OutlinedTextField(
                value = loginUser, onValueChange = { loginUser = it }, label = { Text("Username or email") }, singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("username-input"),
            )
            Spacer(modifier = Modifier.height(8.dp))
            OutlinedTextField(
                value = loginPass, onValueChange = { loginPass = it }, label = { Text("Password") }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                modifier = Modifier.fillMaxWidth().testTag("password-input"),
            )
            state.statusBanner?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("login-banner")) }
            state.offlineNotice?.let { Text(it, modifier = Modifier.testTag("offline-notice")) }
            if (state.hasOfflineSavedSession) {
                Button(onClick = { runIo { state.tryRestore() } }, enabled = !state.busy, modifier = touchMod().testTag("retry-restore-button")) { Text("Retry connection") }
            }
            Spacer(modifier = Modifier.height(12.dp))
            Button(
                onClick = { val u = loginUser; val p = loginPass; loginPass = ""; runIo { state.loginPassword(state.serverInput, u, p) } },
                enabled = state.serverInput.isNotBlank() && loginUser.isNotBlank() && loginPass.isNotEmpty() && !state.busy,
                modifier = touchMod().fillMaxWidth().testTag("password-login-button"),
            ) { Text(if (state.busy) "Signing in…" else "Sign in") }
            Spacer(modifier = Modifier.height(8.dp))
            Button(
                onClick = {
                    val intent: Intent? = state.beginSsoBrowserIntent()
                    if (intent != null) try { context.startActivity(intent); state.watchSsoCallback() }
                    catch (_: Exception) { Toast.makeText(context, "No browser available for SSO", Toast.LENGTH_SHORT).show() }
                },
                enabled = state.serverInput.isNotBlank() && !state.busy,
                modifier = touchMod().fillMaxWidth().testTag("sso-login-button"),
            ) { Text("Sign in with SSO") }
            if (state.hasOfflineSavedSession) {
                Spacer(modifier = Modifier.height(8.dp))
                Button(onClick = { runIo { state.logout() } }, enabled = !state.busy, modifier = touchMod().fillMaxWidth().testTag("offline-logout-button")) { Text("Sign out locally") }
            }
        }
    }
}

@Composable
private fun touchMod(): Modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)
