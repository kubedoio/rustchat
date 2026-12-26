package io.rustchat.lite.android

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.normalizeId

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    LiteHomeScreen()
                }
            }
        }
    }
}

@Composable
internal fun LiteHomeScreen() {
    val view = LocalView.current
    LaunchedEffect(view) {
        // This records submission to Android's render pipeline, not guaranteed panel visibility.
        // Android exposes no display timestamp here; compare startup budgets per platform.
        view.viewTreeObserver.registerFrameCommitCallback {
            LiteStartupMarkers.firstInteractive()
        }
    }

    var input by rememberSaveable { mutableStateOf("NE9RK39EUCJP8JNSEJUBEF4YYY") }
    var normalizedId by rememberSaveable { mutableStateOf<String?>(null) }
    var hasError by rememberSaveable { mutableStateOf(false) }

    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Text("RustChat Lite", style = MaterialTheme.typography.headlineMedium)
        Spacer(modifier = Modifier.height(8.dp))
        Text("G1 Android feasibility prototype")
        Spacer(modifier = Modifier.height(24.dp))
        OutlinedTextField(
            value = input,
            onValueChange = { input = it },
            label = { Text("Mattermost ID or UUID") },
            singleLine = true,
        )
        Spacer(modifier = Modifier.height(12.dp))
        Button(
            modifier = Modifier.testTag("normalize-id"),
            onClick = {
                try {
                    normalizedId = normalizeId(input)
                    hasError = false
                } catch (_: FfiException) {
                    normalizedId = null
                    hasError = true
                }
            },
        ) {
            Text("Normalize with Rust")
        }
        normalizedId?.let {
            Spacer(modifier = Modifier.height(16.dp))
            Text("Canonical ID: $it", modifier = Modifier.testTag("normalized-id"))
        }
        if (hasError) {
            Spacer(modifier = Modifier.height(16.dp))
            Text("Enter a valid Mattermost ID or UUID.", color = MaterialTheme.colorScheme.error)
        }
    }
}
