package io.rustchat.lite.android

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import uniffi.rustchat_lite_ffi.ChannelRecord

class ChatUsabilityTest {
    @get:Rule val ui = createAndroidComposeRule<ComponentActivity>()

    private fun compact(content: @Composable () -> Unit) {
        ui.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 1.5f)) {
                MaterialTheme {
                    Box(Modifier.size(320.dp, 360.dp).testTag("viewport")) { content() }
                }
            }
        }
    }

    private fun visible(tag: String) = ui.onNodeWithTag(tag, useUnmergedTree = true).assertIsDisplayed().also {
        val frame = ui.onNodeWithTag("viewport").getUnclippedBoundsInRoot()
        val rect = it.getUnclippedBoundsInRoot()
        assertTrue("$tag outside viewport", rect.left >= frame.left && rect.right <= frame.right &&
            rect.top >= frame.top && rect.bottom <= frame.bottom)
    }

    @Test fun longChannelWithCountsCanBeOpened() {
        val channel = ChannelRecord("general", "team", "O", "Frontend builds and deployment", "builds", "", "", 0L)
        var selected: ChannelRecord? = null
        compact {
            ChannelListScreen(listOf(channel), mapOf(channel.id to 123), { selected = it },
                mentionsByChannel = mapOf(channel.id to 12))
        }
        visible("unread-general").assertContentDescriptionEquals("123 unread messages")
        visible("mention-general").assertContentDescriptionEquals("12 mentions")
        visible("channel-row-general").assertHeightIsAtLeast(48.dp).performClick()
        ui.runOnIdle { assertEquals(channel, selected) }
    }

    @Test fun composeAndSendOnceInReducedHeight() {
        val sent = mutableListOf<String>()
        compact {
            var draft by remember { mutableStateOf("") }
            MessagesScreen(listOf(MessageItem("one", "general", "peer", "Hi", 100L, "sent", null)),
                hasMore = false, selfUserId = "me", input = draft, onInputChange = { draft = it },
                onSend = { sent.add(draft) }, onLoadOlder = {}, onRetry = {})
        }
        visible("send-button").assertIsNotEnabled()
        visible("composer-input").performTextInput("Hello\nteam")
        val field = visible("composer-input").getUnclippedBoundsInRoot()
        val send = visible("send-button").assertIsEnabled().assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        val button = send.getUnclippedBoundsInRoot()
        assertTrue(field.right <= button.left || button.right <= field.left)
        assertTrue(visible("message-text-one").getUnclippedBoundsInRoot().bottom <= field.top)
        send.performClick()
        ui.runOnIdle { assertEquals(listOf("Hello\nteam"), sent) }
    }
}
