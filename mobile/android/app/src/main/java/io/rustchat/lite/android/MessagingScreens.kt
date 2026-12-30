package io.rustchat.lite.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.lazy.LazyColumn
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
) {
    LazyColumn(modifier = modifier.testTag("channel-list")) {
        items(channels, key = { it.id }) { ch ->
            val label = displayText(ch.displayName.ifBlank { ch.name })
            Row(
                modifier = Modifier.fillMaxWidth().sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val peerStatus = dmPeerUserId(ch, selfUserId)?.let { presenceByUser[it] }
                Column(
                    modifier = Modifier.weight(1f).sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                        .clickable { onSelect(ch) }.testTag("channel-row-${ch.id}")
                        .semantics { contentDescription = "Channel $label" },
                ) {
                    Text(text = label, style = MaterialTheme.typography.titleMedium)
                }
                if (peerStatus != null) {
                    Text(
                        text = presenceLabel(peerStatus), style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("presence-${ch.id}").semantics { contentDescription = presenceDescription(peerStatus) },
                    )
                }
                val unread = unreadByChannel[ch.id] ?: 0
                val mentions = mentionsByChannel[ch.id] ?: 0
                if (unread > 0) Text("($unread)", modifier = Modifier.testTag("unread-${ch.id}").semantics { contentDescription = "$unread unread messages" })
                if (mentions > 0) Text("@$mentions", modifier = Modifier.testTag("mention-${ch.id}").padding(start = 8.dp).semantics { contentDescription = "$mentions mentions" })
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
    presenceByUser: Map<String, String> = emptyMap(),
    sendEnabled: Boolean? = null,
    topContent: @Composable () -> Unit = {},
    messageFooter: @Composable (MessageItem) -> Unit = {},
    bottomContent: @Composable () -> Unit = {},
) {
    Column(modifier = modifier.fillMaxSize().imePadding()) {
        if (offline) Text("Offline — messages may be delayed", modifier = Modifier.testTag("offline-banner"))
        if (errorText != null) Text(errorText, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("error-banner"))
        topContent()
        if (hasMore) {
            Button(
                onClick = onLoadOlder,
                modifier = Modifier.testTag("load-older").sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                    .semantics { contentDescription = "Load older messages" },
            ) { Text("Load older") }
        }
        LazyColumn(modifier = Modifier.weight(1f).testTag("message-list")) {
            items(messages, key = { it.id }) { m ->
                Column(Modifier.fillMaxWidth().testTag("message-${m.id}").padding(horizontal = 12.dp, vertical = 4.dp)) {
                    Text(text = displayText(m.text), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.testTag("message-text-${m.id}"))
                    val senderStatus = if (m.senderId != selfUserId) presenceByUser[m.senderId] else null
                    if (senderStatus != null) {
                        Text(
                            text = presenceLabel(senderStatus), style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.testTag("sender-presence-${m.id}").semantics { contentDescription = presenceDescription(senderStatus) },
                        )
                    }
                    if (m.sendState == "sending") Text("Sending…", style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("sending-${m.id}"))
                    if (m.sendState == "sent" && (selfUserId.isEmpty() || m.senderId == selfUserId)) {
                        var editing by remember(m.id) { mutableStateOf(false) }
                        var draft by remember(m.id, m.text) { mutableStateOf(m.text) }
                        Row {
                            Button(onClick = { editing = !editing }, modifier = Modifier.testTag("edit-${m.id}").sizeIn(minWidth = 48.dp, minHeight = 48.dp).semantics { contentDescription = "Edit message" }) { Text("Edit") }
                            Button(onClick = { onDelete(m) }, modifier = Modifier.testTag("delete-${m.id}").sizeIn(minWidth = 48.dp, minHeight = 48.dp).semantics { contentDescription = "Delete message" }) { Text("Delete") }
                        }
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
                    messageFooter(m)
                }
            }
        }
        bottomContent()
        Row(Modifier.fillMaxWidth()) {
            OutlinedTextField(
                value = input, onValueChange = onInputChange, maxLines = 5,
                modifier = Modifier.weight(1f).sizeIn(minWidth = 48.dp, minHeight = 48.dp).testTag("composer-input")
                    .semantics { contentDescription = "Message input" },
            )
            Button(
                onClick = onSend, enabled = sendEnabled ?: (input.isNotBlank() && input.length <= 4000),
                modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp).testTag("send-button")
                    .semantics { contentDescription = "Send message" },
            ) { Text("Send") }
        }
    }
}
