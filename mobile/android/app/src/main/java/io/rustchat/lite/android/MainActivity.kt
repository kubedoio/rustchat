package io.rustchat.lite.android

import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    private var appState: LiteAppState? = null
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val state = LiteAppState(applicationContext)
        appState = state
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    LiteRootApp(state)
                }
            }
        }
    }
    override fun onStart() { super.onStart(); appState?.setForeground(true) }
    override fun onStop() { appState?.setForeground(false); super.onStop() }
    override fun onDestroy() { appState?.close(); appState = null; super.onDestroy() }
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
    var restoredOnce by remember(state) { mutableStateOf(false) }
    LaunchedEffect(state) { if (!restoredOnce) { restoredOnce = true; withContext(Dispatchers.IO) { state.tryRestore() } } }
    var loginUser by rememberSaveable { mutableStateOf("") }
    var loginPass by remember { mutableStateOf("") }
    var composer by remember { mutableStateOf("") }
    val touchMod = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)

    when (state.screen) {
        "channels" -> Column(Modifier.fillMaxSize().padding(12.dp)) {
            if (state.offline) Text("Offline — reconnecting", modifier = Modifier.testTag("channels-offline"))
            state.statusBanner?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text("Channels — ${state.username}", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                if (state.teamMentionTotal > 0) Text(
                    "@${state.teamMentionTotal}",
                    modifier = Modifier.testTag("team-mentions-badge").padding(horizontal = 4.dp).semantics { contentDescription = "${state.teamMentionTotal} mentions in teams" },
                )
                Button(onClick = { runIo { state.logout() } }, enabled = !state.busy, modifier = touchMod.testTag("logout-button")) { Text("Sign out") }
            }
            ChannelListScreen(
                channels = state.channels, unreadByChannel = state.unreadByChannel,
                onSelect = { ch -> runIo { state.openChannel(ch) } }, modifier = Modifier.weight(1f),
                mentionsByChannel = state.mentionsByChannel, presenceByUser = state.presenceByUser, selfUserId = state.currentUserId,
            )
        }
        "messages" -> Column(Modifier.fillMaxSize().padding(horizontal = 8.dp, vertical = 4.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Button(onClick = { runIo { state.backToChannels() } }, modifier = touchMod.testTag("back-button")) { Text("Back") }
                Column(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                    Text(state.activeChannelName, style = MaterialTheme.typography.titleMedium)
                    val peerStatus = state.activeDmPeerId?.let { state.presenceByUser[it] }
                    if (peerStatus != null) Text(
                        presenceLabel(peerStatus), style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("header-presence").semantics { contentDescription = presenceDescription(peerStatus) },
                    )
                }
                Button(onClick = { runIo { state.logout() } }, enabled = !state.busy, modifier = touchMod.testTag("logout-button")) { Text("Sign out") }
            }
            MessagesScreen(
                messages = state.messages, hasMore = state.hasMore, offline = state.offline, errorText = state.statusBanner,
                input = composer, onInputChange = { composer = it },
                onSend = { val t = composer; composer = ""; runIo { state.send(t) } },
                onLoadOlder = { runIo { state.loadOlder() } }, onRetry = { runIo { state.retry(it) } },
                onEdit = { m, t -> runIo { state.edit(m, t) } }, onDelete = { runIo { state.delete(it) } },
                modifier = Modifier.weight(1f), selfUserId = state.currentUserId, presenceByUser = state.presenceByUser,
            )
        }
        else -> Column(
            modifier = Modifier.fillMaxSize().padding(24.dp), verticalArrangement = Arrangement.Center,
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
                Button(onClick = { runIo { state.tryRestore() } }, enabled = !state.busy, modifier = touchMod.testTag("retry-restore-button")) { Text("Retry connection") }
            }
            Spacer(modifier = Modifier.height(12.dp))
            Button(
                onClick = { val u = loginUser; val p = loginPass; loginPass = ""; runIo { state.loginPassword(state.serverInput, u, p) } },
                enabled = state.serverInput.isNotBlank() && loginUser.isNotBlank() && loginPass.isNotEmpty() && !state.busy,
                modifier = touchMod.fillMaxWidth().testTag("password-login-button"),
            ) { Text(if (state.busy) "Signing in…" else "Sign in") }
            Spacer(modifier = Modifier.height(8.dp))
            Button(
                onClick = {
                    val intent: Intent? = state.beginSsoBrowserIntent()
                    if (intent != null) try { context.startActivity(intent); state.watchSsoCallback() }
                    catch (_: Exception) { Toast.makeText(context, "No browser available for SSO", Toast.LENGTH_SHORT).show() }
                },
                enabled = state.serverInput.isNotBlank() && !state.busy,
                modifier = touchMod.fillMaxWidth().testTag("sso-login-button"),
            ) { Text("Sign in with SSO") }
            if (state.hasOfflineSavedSession) {
                Spacer(modifier = Modifier.height(8.dp))
                Button(onClick = { runIo { state.logout() } }, enabled = !state.busy, modifier = touchMod.fillMaxWidth().testTag("offline-logout-button")) { Text("Sign out locally") }
            }
        }
    }
}
