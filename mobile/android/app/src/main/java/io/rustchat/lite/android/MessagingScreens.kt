package io.rustchat.lite.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import uniffi.rustchat_lite_ffi.ChannelRecord

// Stateless plain-text screens. Messages render only via Text composables: no WebView,
// HTML/markdown parser, clickable URL auto-open, or external image/preview loading.

@Composable
internal fun ChannelListScreen(
    channels: List<ChannelRecord>,
    unreadByChannel: Map<String, Int> = emptyMap(),
    onSelect: (ChannelRecord) -> Unit,
    modifier: Modifier = Modifier,
    mentionsByChannel: Map<String, Int> = emptyMap(),
    presenceByUser: Map<String, String> = emptyMap(),
    selfUserId: String = "",
    listState: LazyListState = rememberLazyListState(),
) {
    LazyColumn(state = listState, modifier = modifier.testTag("channel-list")) {
        for ((direct, channelsInGroup) in channels.groupBy { it.channelType in listOf("D", "G") }.toSortedMap()) {
            item { Text(if (direct) "Direct messages" else "Channels", Modifier.padding(12.dp), color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelLarge) }
            items(channelsInGroup, key = { it.id }) { ch ->
                val label = displayText(ch.displayName.ifBlank { ch.name })
                val peerStatus = dmPeerUserId(ch, selfUserId)?.let { presenceByUser[it] }
                val unread = unreadByChannel[ch.id] ?: 0
                Row(Modifier.fillMaxWidth().clickable { onSelect(ch) }.testTag("channel-row-${ch.id}")
                    .semantics { contentDescription = "Channel $label" }.heightIn(min = 52.dp).padding(horizontal = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    val icon = when { direct -> label.take(1).uppercase(); ch.channelType == "P" -> "🔒"; else -> "#" }
                    Surface(shape = RoundedCornerShape(12.dp), color = MaterialTheme.colorScheme.surfaceContainer) {
                        Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) { Text(icon, color = MaterialTheme.colorScheme.primary) }
                    }
                    Text(label, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis,
                        fontWeight = if (unread > 0) FontWeight.Bold else FontWeight.Normal)
                    if (peerStatus != null) {
                        Text(
                            text = presenceLabel(peerStatus), style = MaterialTheme.typography.bodySmall,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 84.dp).testTag("presence-${ch.id}").semantics { contentDescription = presenceDescription(peerStatus) },
                        )
                    }
                    val mentions = mentionsByChannel[ch.id] ?: 0
                    if (unread > 0) Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.primary) {
                        Text(if (unread > 999) "999+" else "$unread", style = MaterialTheme.typography.labelMedium,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp).testTag("unread-${ch.id}").semantics { contentDescription = "$unread unread messages" })
                    }
                    if (mentions > 0) Text("@$mentions", modifier = Modifier.testTag("mention-${ch.id}").padding(start = 8.dp).semantics { contentDescription = "$mentions mentions" })
                }
            }
        }
    }
}

@Composable
internal fun MessagesScreen(
    messages: List<MessageItem>,
    hasMore: Boolean = true,
    offline: Boolean = false,
    errorText: String? = null,
    input: String,
    onInputChange: (String) -> Unit,
    onSend: () -> Unit,
    onLoadOlder: () -> Unit,
    onRetry: (MessageItem) -> Unit,
    onEdit: (MessageItem, String) -> Unit = { _, _ -> },
    onDelete: (MessageItem) -> Unit = {},
    modifier: Modifier = Modifier,
    selfUserId: String = "",
    sendEnabled: Boolean? = null,
    senderNames: Map<String, String> = emptyMap(),
    attach: @Composable () -> Unit = {},
    messageFooter: @Composable (MessageItem, Boolean, () -> Unit, @Composable () -> Unit) -> Unit = { _, _, _, _ -> },
    bottomContent: @Composable () -> Unit = {},
) {
    Column(modifier = modifier.fillMaxSize().imePadding()) {
        if (offline) Text("Offline — messages may be delayed", modifier = Modifier.testTag("offline-banner"))
        if (errorText != null) Text(errorText, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("error-banner"))
        val timeline = rememberLazyListState()
        val clock = android.text.format.DateFormat.getTimeFormat(androidx.compose.ui.platform.LocalContext.current)
        val day = java.text.DateFormat.getDateInstance(java.text.DateFormat.MEDIUM)
        LazyColumn(state = timeline, reverseLayout = true, modifier = Modifier.weight(1f).testTag("message-list")) {
            itemsIndexed(messages, key = { _, m -> m.id }) { index, m ->
                val older = messages.getOrNull(index + 1)
                val date = day.format(java.util.Date(m.createAt))
                val newDay = older != null && date != day.format(java.util.Date(older.createAt))
                val groupStart = newDay || older?.senderId != m.senderId || m.createAt - older.createAt !in 0L..300000L
                val author = if (m.senderId == selfUserId) "You" else senderNames[m.senderId].orEmpty().ifBlank { "Member ${m.senderId.takeLast(4)}" }
                var actions by remember { mutableStateOf(false) }
                var editing by remember { mutableStateOf(false) }
                var deleting by remember { mutableStateOf(false) }
                Column(Modifier.fillMaxWidth().testTag("message-${m.id}").padding(horizontal = 8.dp, vertical = 3.dp)) {
                    if (newDay || (older == null && !hasMore)) {
                        Text(date, Modifier.align(Alignment.CenterHorizontally).padding(vertical = 8.dp),
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            if (groupStart) Text("$author   ${clock.format(java.util.Date(m.createAt))}", Modifier.testTag("sender-${m.id}"),
                                style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                            if (m.text.isNotEmpty()) Text(displayText(m.text), Modifier.testTag("message-text-${m.id}"))
                        }
                        if (m.sendState == "sent") IconButton({ actions = true }, Modifier.testTag("actions-${m.id}").semantics { contentDescription = "Message actions for $author" }) {
                            Text("⋮", style = MaterialTheme.typography.titleLarge)
                        }
                    }
                    if (m.sendState == "sending") Text("Sending…", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("sending-${m.id}"))
                    if (deleting) AlertDialog(onDismissRequest = { deleting = false }, title = { Text("Delete message?") },
                        confirmButton = { TextButton({ deleting = false; onDelete(m) }) { Text("Delete") } },
                        dismissButton = { TextButton({ deleting = false }) { Text("Cancel") } })
                    if (m.sendState == "sent" && m.senderId == selfUserId) {
                        var draft by remember(m.text) { mutableStateOf(m.text) }
                        if (editing) Row {
                            OutlinedTextField(value = draft, onValueChange = { draft = it }, modifier = Modifier.weight(1f).testTag("edit-input-${m.id}"))
                            Button(onClick = { if (draft.isNotBlank()) { onEdit(m, draft); editing = false } }, modifier = Modifier.testTag("save-edit-${m.id}").sizeIn(minWidth = 48.dp, minHeight = 48.dp).semantics { contentDescription = "Save edited message" }) { Text("Save") }
                        }
                    }
                    if (m.sendState == "failed") {
                        Text("Not sent — tap retry", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("failed-${m.id}"))
                        Button(
                            onClick = { onRetry(m) },
                            modifier = Modifier.testTag("retry-${m.clientMsgId ?: m.id}").sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                                .semantics { contentDescription = "Retry sending message" },
                        ) { Text("Retry") }
                    }
                    messageFooter(m, actions, { actions = false }) {
                        if (m.senderId == selfUserId && m.sendState == "sent") {
                            TextButton({ actions = false; editing = true }, Modifier.testTag("edit-${m.id}")) { Text("Edit") }
                            TextButton({ actions = false; deleting = true }, Modifier.testTag("delete-${m.id}")) { Text("Delete", color = MaterialTheme.colorScheme.error) }
                        }
                    }
                }
            }
            if (hasMore) item { TextButton(onLoadOlder, Modifier.testTag("load-older").heightIn(min = 48.dp).semantics { contentDescription = "Load older messages" }) { Text("Load older") } }
        }
        bottomContent()
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            attach()
            OutlinedTextField(placeholder = { Text("Message") }, shape = RoundedCornerShape(24.dp),
                value = input, onValueChange = onInputChange, maxLines = 5,
                modifier = Modifier.weight(1f).sizeIn(minWidth = 48.dp, minHeight = 48.dp).testTag("composer-input")
                    .semantics { contentDescription = "Message input" },
            )
            FilledIconButton(
                onClick = onSend, enabled = sendEnabled ?: (input.isNotBlank() && input.length <= 4000),
                modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp).testTag("send-button")
                    .semantics { contentDescription = "Send message" },
            ) { Text("➤") }
        }
    }
}
