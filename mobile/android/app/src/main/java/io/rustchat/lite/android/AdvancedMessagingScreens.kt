package io.rustchat.lite.android

import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.unit.dp
import java.io.FileNotFoundException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.rustchat_lite_ffi.filePreviewPolicy

@Composable
private fun rememberAdvRunner(): (suspend () -> Unit) -> Unit {
    val scope = rememberCoroutineScope()
    return remember(scope) { { work -> scope.launch { withContext(Dispatchers.IO) { work() } } } }
}

private fun actionMod(tag: String, description: String): Modifier = Modifier
    .sizeIn(minWidth = 48.dp, minHeight = 48.dp)
    .semantics(mergeDescendants = true) { this.testTag = tag; contentDescription = description }

internal fun formatAttachmentBytes(size: Long): String = when {
    size < 1024L -> "$size B"
    size < 1024L * 1024L -> "${size / 1024L} KiB"
    else -> "${size / (1024L * 1024L)} MiB"
}

@Composable
internal fun AdvancedPanelScreen(
    mode: String,
    controller: AdvancedMessagingController,
    teamId: String,
    channelId: String?,
    onBack: () -> Unit,
    onOpenThread: (String, String) -> Unit,
    modifier: Modifier = Modifier,
    pushCoordinator: PushCoordinator? = null,
) {
    val title = when (mode) {
        "threads" -> "Followed threads"
        "thread" -> "Thread"
        "search" -> "Search team messages"
        "pinned" -> "Pinned messages"
        else -> "Status & notifications"
    }
    LaunchedEffect(controller, mode) { controller.clearErrorMessages() }
    Column(modifier = modifier.fillMaxSize().testTag("advanced-panel")) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Button(onClick = onBack, modifier = actionMod("advanced-back", "Back from advanced messaging")) { Text("Back") }
            Text(title, Modifier.weight(1f).padding(horizontal = 8.dp), style = MaterialTheme.typography.titleMedium)
        }
        controller.permissionMessage?.let {
            Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-permission-banner"))
        }
        controller.errorMessage?.let {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.weight(1f).testTag("advanced-error-banner"))
                Button(onClick = { controller.clearErrorMessages() }, modifier = actionMod("advanced-error-dismiss", "Dismiss error message")) { Text("Dismiss") }
            }
        }
        when (mode) {
            "threads" -> FollowedThreadsContent(controller, teamId, onOpenThread)
            "thread" -> ThreadDetailContent(controller, onOpenThread)
            "search" -> TeamSearchContent(controller, teamId, onOpenThread)
            "pinned" -> channelId?.let { PinnedPostsContent(controller, it, teamId, onOpenThread) }
                ?: Text("Open a channel to view pinned messages.")
            else -> NotificationSettingsContent(controller, pushCoordinator)
        }
    }
}

@Composable
private fun FollowedThreadsContent(
    controller: AdvancedMessagingController,
    teamId: String,
    onOpenThread: (String, String) -> Unit,
) {
    val runAdv = rememberAdvRunner()
    LaunchedEffect(controller, teamId) {
        withContext(Dispatchers.IO) { controller.loadFollowedThreads(teamId, 0, 25, controller.followedUnreadOnly, false) }
    }
    Column(Modifier.fillMaxSize()) {
    Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
        OutlinedButton(
            onClick = { runAdv { controller.loadFollowedThreads(teamId, 0, 25, !controller.followedUnreadOnly, false) } },
            modifier = actionMod("advanced-threads-unread-filter", "Filter followed threads to unread only"),
        ) { Text(if (controller.followedUnreadOnly) "Showing unread" else "Show unread only") }
        if (controller.followedHasMore) {
            Button(
                onClick = { runAdv { controller.loadMoreFollowedThreads() } },
                modifier = actionMod("advanced-threads-more", "Load more followed threads"),
            ) { Text("Load more threads") }
        }
    }
    controller.threadError?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-threads-error")) }
    LazyColumn(Modifier.fillMaxWidth().weight(1f).testTag("advanced-followed-list")) {
        items(controller.followedThreads, key = { it.id }) { t ->
            Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                Text(displayText(t.post.message).ifBlank { "(attachment thread)" }, style = MaterialTheme.typography.bodyLarge)
                Text("${t.replyCount} replies · ${t.unreadReplies} unread replies · following=${t.isFollowing}", style = MaterialTheme.typography.bodySmall)
                Button(
                    onClick = { onOpenThread(t.id, teamId) },
                    modifier = actionMod("advanced-open-followed-${t.id}", "Open thread ${displayText(t.post.message).take(60)}"),
                ) { Text("Open thread") }
            }
        }
    }
    }
}

@Composable
private fun ThreadDetailContent(
    controller: AdvancedMessagingController,
    onOpenThread: (String, String) -> Unit,
) {
    val runAdv = rememberAdvRunner()
    val root = controller.activeThreadRoot
    Column(Modifier.fillMaxSize()) {
    if (controller.activeThreadLoading) LinearProgressIndicator(Modifier.fillMaxWidth().testTag("advanced-thread-loading"))
    controller.threadError?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-thread-error")) }
    if (root != null) {
        Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
            Text(displayText(root.message).ifBlank { "(attachment post)" }, style = MaterialTheme.typography.titleSmall, modifier = Modifier.testTag("advanced-thread-root"))
            PostAttachmentsView(controller, root.fileIds)
            if (!controller.activeThreadTeamId.isNullOrBlank()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    Button(
                        onClick = {
                            val tid = controller.activeThreadId ?: return@Button
                            val team = controller.activeThreadTeamId ?: return@Button
                            runAdv { controller.setThreadFollowing(tid, team, !controller.activeThreadFollowing) }
                        },
                        modifier = actionMod("advanced-follow-toggle", if (controller.activeThreadFollowing) "Unfollow thread" else "Follow thread"),
                    ) { Text(if (controller.activeThreadFollowing) "Unfollow" else "Follow") }
                    Button(
                        onClick = {
                            val tid = controller.activeThreadId ?: return@Button
                            val team = controller.activeThreadTeamId ?: return@Button
                            runAdv { controller.markThreadRead(tid, team) }
                        },
                        modifier = actionMod("advanced-mark-read", "Mark thread read"),
                    ) { Text("Mark read") }
                }
            }
            Text(
                if (controller.activeThreadFollowing) "Following this thread" else "Not following this thread",
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("advanced-follow-status"),
            )
        }
        LazyColumn(Modifier.fillMaxWidth().weight(1f).testTag("advanced-thread-replies")) {
            items(controller.activeThreadReplies, key = { it.id }) { p ->
                Column(Modifier.fillMaxWidth().padding(vertical = 4.dp).testTag("advanced-reply-${p.id}")) {
                    Text(displayText(p.message), style = MaterialTheme.typography.bodyLarge)
                    if (controller.activeThreadNextCursor != null && p.id == controller.activeThreadReplies.lastOrNull()?.id) {
                        Button(
                            onClick = { runAdv { controller.loadMoreThreadReplies() } },
                            modifier = actionMod("advanced-more-replies", "Load more thread replies"),
                        ) { Text("Load more replies") }
                    }
                    AdvancedMessageActions(
                        controller = controller,
                        postId = p.id,
                        rootId = p.rootId.ifBlank { root.id },
                        fileIds = p.fileIds,
                        teamId = controller.activeThreadTeamId.orEmpty(),
                        isPinned = p.isPinned,
                        onOpenThread = onOpenThread,
                    )
                }
            }
        }
        AttachmentComposerControls(controller, root.channelId)
        controller.replyError?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-reply-error")) }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(
                value = controller.replyDraft,
                onValueChange = { controller.updateReplyDraft(it) },
                label = { Text("Reply") },
                maxLines = 4,
                modifier = Modifier.weight(1f).sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                    .testTag("advanced-reply-input").semantics { contentDescription = "Thread reply input" },
            )
            Button(
                onClick = { runAdv { controller.replyToActiveThread(controller.replyDraft, controller.readyAttachmentIds) } },
                enabled = (controller.replyDraft.isNotBlank() || controller.readyAttachmentIds.isNotEmpty()) && !controller.replySending && root.rootId.isEmpty(),
                modifier = actionMod("advanced-reply-send", "Send thread reply"),
            ) { Text(if (controller.replySending) "Sending…" else "Reply") }
        }
    }
    }
}

@Composable
private fun TeamSearchContent(
    controller: AdvancedMessagingController,
    teamId: String,
    onOpenThread: (String, String) -> Unit,
) {
    var terms by remember(controller) { mutableStateOf(controller.searchQuery) }
    val runAdv = rememberAdvRunner()
    Column(Modifier.fillMaxSize()) {
    Text("Plain case-insensitive substring search only; operators like in: or from: are matched as literal text.", style = MaterialTheme.typography.bodySmall)
    OutlinedTextField(
        value = terms,
        onValueChange = { terms = it },
        label = { Text("Search phrase") },
        singleLine = true,
        enabled = controller.canSearch(),
        modifier = Modifier.fillMaxWidth().sizeIn(minWidth = 48.dp, minHeight = 48.dp)
            .testTag("advanced-search-input").semantics { contentDescription = "Team search terms" },
    )
    Row {
        Button(
            onClick = { runAdv { controller.searchTeam(teamId, terms, 0L, 50L) } },
            enabled = controller.canSearch() && !controller.searchLoading && terms.trim().isNotEmpty(),
            modifier = actionMod("advanced-search-submit", "Run team search"),
        ) { Text(if (controller.searchLoading) "Searching…" else "Search") }
        if (controller.searchHasMore && !controller.searchUnsupported) {
            Button(
                onClick = { runAdv { controller.searchNextPage(teamId) } },
                enabled = !controller.searchLoading,
                modifier = actionMod("advanced-search-more", "Load next search page"),
            ) { Text("Next page") }
        }
    }
    if (controller.searchUnsupported) {
        Text("Search is unavailable on this server.", color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-search-unsupported"))
    }
    controller.searchError?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-search-error")) }
    LazyColumn(Modifier.fillMaxWidth().weight(1f).testTag("advanced-search-results")) {
        items(controller.searchResults, key = { it.id }) { p ->
            Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                Text(displayText(p.message), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.testTag("advanced-search-text-${p.id}"))
                Button(
                    onClick = { onOpenThread(if (p.rootId.isNotBlank()) p.rootId else p.id, teamId) },
                    modifier = actionMod("advanced-search-open-${p.id}", "Open search result thread"),
                ) { Text("Open thread") }
            }
        }
    }
    }
}

@Composable
private fun PinnedPostsContent(
    controller: AdvancedMessagingController,
    channelId: String,
    teamId: String,
    onOpenThread: (String, String) -> Unit,
) {
    val runAdv = rememberAdvRunner()
    LaunchedEffect(controller, channelId) {
        withContext(Dispatchers.IO) { controller.loadPinnedPosts(channelId) }
    }
    Column(Modifier.fillMaxSize()) {
    Button(
        onClick = { runAdv { controller.loadPinnedPosts(channelId) } },
        modifier = actionMod("advanced-pinned-refresh", "Refresh pinned messages"),
    ) { Text("Refresh pinned") }
    LazyColumn(Modifier.fillMaxWidth().weight(1f).testTag("advanced-pinned-list")) {
        items(controller.pinnedPosts, key = { it.id }) { p ->
            Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                Text(displayText(p.message).ifBlank { "(attachment post)" }, style = MaterialTheme.typography.bodyLarge)
                AdvancedMessageActions(
                    controller = controller,
                    postId = p.id,
                    rootId = p.rootId,
                    fileIds = p.fileIds,
                    teamId = teamId,
                    isPinned = true,
                    onOpenThread = onOpenThread,
                )
            }
        }
    }
    }
}

@Composable
private fun NotificationSettingsContent(controller: AdvancedMessagingController, pushCoordinator: PushCoordinator? = null) {
    val runAdv = rememberAdvRunner()
    val context = LocalContext.current
    val push = pushCoordinator ?: remember(context) { LitePushRuntime.get(context) }
    val pushPermissionLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { _ ->
        runAdv { push.syncRegistration() }
    }
    LaunchedEffect(controller) {
        withContext(Dispatchers.IO) {
            if (controller.capabilities == null) controller.loadCapabilities()
            controller.loadNotificationSettings()
        }
    }
    controller.notificationError?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("advanced-notification-error")) }
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
        Text("Current status: ${controller.currentStatus ?: "unknown"}", modifier = Modifier.testTag("advanced-current-status"))
        if (controller.canUseStatuses()) {
            Text("User status")
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (s in listOf("online", "away", "dnd", "offline")) {
                    Button(onClick = { runAdv { controller.updateStatus(s) } }, modifier = actionMod("advanced-status-$s", "Set status $s")) { Text(s) }
                }
            }
        } else {
            Text("Status updates are unavailable on this server.", modifier = Modifier.testTag("advanced-status-unavailable"))
        }
        if ("preferences" !in controller.unsupportedFeatures) {
            Text("Push preference (user preferences): ${controller.pushPreference}", modifier = Modifier.testTag("advanced-push-current"))
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (v in listOf("all", "mention", "none")) {
                    Button(onClick = { runAdv { controller.updatePushPreference(v) } }, modifier = actionMod("advanced-push-$v", "Set push preference $v")) { Text("Push $v") }
                }
            }
            Text("Profile notification defaults (merged with existing profile notify_props)", style = MaterialTheme.typography.titleSmall)
            Text("Profile push: current profile keys are preserved on save")
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (v in listOf("all", "mention", "none")) {
                    Button(onClick = { runAdv { controller.updateProfileNotifyProps(push = v) } }, modifier = actionMod("advanced-profile-push-$v", "Set profile notify push $v")) { Text("Profile push $v") }
                }
            }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (v in listOf("true", "false")) {
                    Button(onClick = { runAdv { controller.updateProfileNotifyProps(email = v) } }, modifier = actionMod("advanced-profile-email-$v", "Set profile email notifications $v")) { Text("Email $v") }
                }
            }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (v in listOf("default", "all", "mention", "none")) {
                    Button(onClick = { runAdv { controller.updateProfileNotifyProps(desktop = v) } }, modifier = actionMod("advanced-profile-desktop-$v", "Set profile desktop notifications $v")) { Text("Desktop $v") }
                }
            }
        } else {
            Text("Notification preferences are unavailable on this server.", modifier = Modifier.testTag("advanced-preferences-unavailable"))
        }
        Text("Native push status: ${push.stateLabel}", modifier = Modifier.testTag("push-status"))
        Text(
            "Push requires Google Play Services, Firebase configuration, and server native push support. " +
                "Without push, messages sync over the foreground connection while the app is open; there is no background polling.",
        )
        Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
            Button(
                onClick = {
                    val enabling = !push.isEnabledForCurrentSession()
                    runAdv { push.setToggleEnabled(enabling) }
                    if (enabling && push.providerAndPlayServicesReady() &&
                        android.os.Build.VERSION.SDK_INT >= 33 && !canPostNotifications(context)
                    ) {
                        pushPermissionLauncher.launch(android.Manifest.permission.POST_NOTIFICATIONS)
                    }
                },
                modifier = actionMod("push-toggle", "Toggle native push registration"),
            ) { Text(if (push.isEnabledForCurrentSession()) "Disable push" else "Enable push") }
            OutlinedButton(
                onClick = { runAdv { push.syncRegistration() } },
                modifier = actionMod("push-sync", "Check and register native push"),
            ) { Text("Sync push") }
            OutlinedButton(
                onClick = {
                    val intent = android.content.Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                        .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.packageName)
                    runCatching { context.startActivity(intent) }
                },
                modifier = actionMod("push-open-settings", "Open system notification settings"),
            ) { Text("Notification settings") }
        }
    }
}

@Composable
internal fun AdvancedMessageActions(
    controller: AdvancedMessagingController,
    postId: String,
    rootId: String,
    fileIds: List<String>,
    teamId: String,
    isPinned: Boolean,
    onOpenThread: (String, String) -> Unit,
    onPinChanged: (uniffi.rustchat_lite_ffi.PostRecord) -> Unit = {},
) {
    val runAdv = rememberAdvRunner()
    var showPicker by remember(postId) { mutableStateOf(false) }
    LaunchedEffect(controller, postId, controller.capabilities?.reactions) {
        if (controller.canUseReactions()) withContext(Dispatchers.IO) { controller.loadReactionsForVisiblePosts(listOf(postId)) }
    }
    if (!postId.startsWith("pending:")) {
        Row(Modifier.horizontalScroll(rememberScrollState())) {
            Button(
                onClick = { onOpenThread(if (rootId.isNotBlank()) rootId else postId, teamId) },
                modifier = actionMod("advanced-thread-open-$postId", "Open thread for message"),
            ) { Text("Thread") }
            if (controller.canUseReactions()) {
                OutlinedButton(
                    onClick = { showPicker = !showPicker },
                    modifier = actionMod("advanced-react-toggle-$postId", "Open reaction picker"),
                ) { Text("React") }
            }
            Button(
                onClick = { runAdv { val updated = controller.setPinned(postId, !isPinned); if (updated != null) onPinChanged(updated) } },
                modifier = actionMod("advanced-pin-$postId", if (isPinned) "Unpin post" else "Pin post"),
            ) { Text(if (isPinned) "Unpin" else "Pin") }
        }
        if (showPicker && controller.canUseReactions()) {
            Column {
                for (row in AdvancedMessagingController.CURATED_REACTIONS.chunked(4)) {
                    Row(Modifier.horizontalScroll(rememberScrollState())) {
                        for (choice in row) {
                            Button(
                                onClick = { runAdv { controller.toggleReaction(postId, choice.shortName) } },
                                modifier = actionMod("advanced-pick-${choice.shortName}-$postId", "Toggle reaction ${choice.shortName}"),
                            ) { Text(choice.label) }
                        }
                    }
                }
            }
        }
        val grouped = controller.reactionsByPost[postId].orEmpty().groupBy { it.emojiName }
        if (grouped.isNotEmpty()) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for ((emoji, list) in grouped.entries.sortedBy { it.key }.take(20)) {
                    val mine = list.any { it.userId == controller.selfUserId }
                    OutlinedButton(
                        onClick = { if (controller.canUseReactions()) runAdv { controller.toggleReaction(postId, emoji) } },
                        enabled = controller.canUseReactions(),
                        modifier = actionMod("advanced-reaction-chip-$postId-$emoji", "Toggle reaction $emoji, ${list.size} reactions${if (mine) ", you reacted" else ""}"),
                    ) { Text("$emoji ${list.size}") }
                }
            }
        }
    }
    PostAttachmentsView(controller, fileIds)
}

@Composable
private fun PostAttachmentsView(controller: AdvancedMessagingController, fileIds: List<String>) {
    if (fileIds.isEmpty()) return
    val runAdv = rememberAdvRunner()
    LaunchedEffect(controller, fileIds.joinToString(","), controller.capabilities?.fileDownload) {
        withContext(Dispatchers.IO) { controller.ensureFileInfos(fileIds) }
    }
    Column(Modifier.fillMaxWidth()) {
        for (fid in fileIds.take(10)) {
            val info = controller.fileInfosById[fid]
            var textPreview by remember(fid) { mutableStateOf<String?>(null) }
            Surface(Modifier.fillMaxWidth().padding(vertical = 2.dp)) {
                Column(Modifier.padding(6.dp)) {
                    if (info == null) {
                        Text("Loading attachment details…", modifier = Modifier.testTag("advanced-file-loading-$fid"))
                    } else {
                        val safeName = displayText(info.name)
                        val policy = filePreviewPolicy(info.mimeType)
                        Text("$safeName · ${formatAttachmentBytes(info.size)} · ${displayText(info.mimeType)}", style = MaterialTheme.typography.bodyMedium)
                        if (policy == "image" && controller.canDownloadFiles()) {
                            val state = controller.downloadsByFileId[fid]
                            LaunchedEffect(fid, info.width, info.height, controller.capabilities?.fileDownload) {
                                if (controller.downloadsByFileId[fid]?.previewBitmap == null) {
                                    withContext(Dispatchers.IO) { controller.loadImagePreview(fid) }
                                }
                            }
                            if (state?.previewBitmap != null) {
                                Image(
                                    bitmap = state.previewBitmap.asImageBitmap(),
                                    contentDescription = "Image preview of $safeName",
                                    modifier = Modifier.fillMaxWidth().heightIn(max = 240.dp).testTag("advanced-preview-$fid"),
                                )
                            } else if (state?.previewLoading == true) {
                                Text("Loading bounded preview…", modifier = Modifier.testTag("advanced-preview-loading-$fid"))
                            } else {
                                Button(
                                    onClick = { runAdv { controller.loadImagePreview(fid) } },
                                    modifier = actionMod("advanced-preview-load-$fid", "Load bounded image preview"),
                                ) { Text("Preview image") }
                            }
                            state?.error?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
                        } else if (policy == "text_metadata") {
                            Text("Plain-text attachment — metadata only inline; use Download to read.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-policy-$fid"))
                        } else {
                            Text("Download-only file type — inline rendering disabled.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-policy-$fid"))
                        }
                        val dState = controller.downloadsByFileId[fid]
                        if (controller.canDownloadFiles()) {
                            if (dState?.downloading == true) {
                                LinearProgressIndicator(Modifier.fillMaxWidth().testTag("advanced-download-progress-$fid"))
                                Text("Downloading ${dState.progress}%", style = MaterialTheme.typography.bodySmall)
                                Button(onClick = { controller.cancelDownload(fid) }, modifier = actionMod("advanced-download-cancel-$fid", "Cancel download")) { Text("Cancel download") }
                            } else {
                                Button(
                                    onClick = { runAdv { controller.downloadAttachment(fid) } },
                                    modifier = actionMod("advanced-download-$fid", "Download $safeName"),
                                ) { Text("Download") }
                            }
                            dState?.error?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-download-error-$fid")) }
                            if (dState?.file != null) {
                                Text("Downloaded ${dState.downloadedBytes} bytes to private cache.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-downloaded-$fid"))
                                if (policy == "text_metadata") {
                                    Button(
                                        onClick = { textPreview = controller.readDownloadedTextPreview(fid) ?: "Text preview unavailable." },
                                        modifier = actionMod("advanced-text-preview-button-$fid", "Preview downloaded plain text"),
                                    ) { Text("Preview text") }
                                    textPreview?.let {
                                        Text(displayText(it), style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-text-preview-$fid"))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun AttachmentComposerControls(controller: AdvancedMessagingController, channelId: String) {
    val context = LocalContext.current
    val runAdv = rememberAdvRunner()
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            try {
                var name = "attachment.bin"
                var size = -1L
                context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { cursor ->
                    if (cursor.moveToFirst()) {
                        name = cursor.getString(0) ?: name
                        val idx = cursor.getColumnIndex(OpenableColumns.SIZE)
                        if (idx >= 0 && !cursor.isNull(idx)) size = cursor.getLong(idx)
                    }
                }
                if (size <= 0L) size = context.contentResolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: size
                controller.stageAttachment(name, size) {
                    context.contentResolver.openInputStream(uri) ?: throw FileNotFoundException("attachment stream unavailable")
                }
            } catch (_: Exception) {
                controller.stageAttachment("invalid.bin", 0L) { throw FileNotFoundException("attachment metadata unavailable") }
            }
        }
    }
    if (controller.canUploadFiles()) {
        Button(
            onClick = {
                launcher.launch(arrayOf("image/png", "image/jpeg", "image/gif", "image/webp", "application/pdf", "text/plain", "text/markdown", "application/zip"))
            },
            modifier = actionMod("advanced-attach-button", "Select document or image attachment"),
        ) { Text("Attach file") }
    } else {
        Text("File upload is disabled or unavailable on this server.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-upload-unavailable"))
    }
    for (item in controller.attachments) {
        Column(Modifier.fillMaxWidth().padding(vertical = 2.dp).testTag("advanced-attachment-item-${item.id}")) {
            Text("${displayText(item.displayName)} · ${formatAttachmentBytes(item.sizeBytes)}", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-attachment-name-${item.id}"))
            if (item.uploading || item.progress > 0) {
                LinearProgressIndicator(progress = { item.progress / 100f }, modifier = Modifier.fillMaxWidth().testTag("advanced-upload-progress-${item.id}"))
            }
            item.error?.let { Text(displayText(it), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-upload-error-${item.id}")) }
            if (item.fileId != null) Text("Uploaded and ready to attach.", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("advanced-uploaded-chip-${item.id}"))
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                if (item.fileId == null && !item.uploading && item.source != null && item.error == null) {
                    Button(onClick = { runAdv { controller.startAttachmentUpload(item.id, channelId) } }, modifier = actionMod("advanced-upload-start-${item.id}", "Upload ${item.displayName}")) { Text("Upload") }
                }
                if (item.uploading) {
                    Button(onClick = { controller.cancelAttachmentUpload(item.id) }, modifier = actionMod("advanced-upload-cancel-${item.id}", "Cancel upload")) { Text("Cancel") }
                }
                Button(onClick = { controller.removeAttachment(item.id) }, modifier = actionMod("advanced-upload-remove-${item.id}", "Remove attachment ${item.displayName}")) { Text("Remove") }
            }
        }
    }
}
