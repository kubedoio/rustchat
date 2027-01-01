package io.rustchat.lite.android

import android.view.ViewGroup
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.ChannelRecord

@RunWith(AndroidJUnit4::class)
class MessagingScreensTest {
    @get:Rule val composeRule = createAndroidComposeRule<androidx.activity.ComponentActivity>()

    private fun msg(id: String, text: String, state: String = "sent", key: String? = null) =
        MessageItem(id, "chan1", "user1", text, 100L, state, key)

    private fun hasWebView(): Boolean {
        var found = false
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().runOnMainSync {
            fun walk(v: android.view.View) {
                if (v.javaClass.name == "android.webkit.WebView") found = true
                if (v is ViewGroup) for (i in 0 until v.childCount) walk(v.getChildAt(i))
            }
            walk(composeRule.activity.window.decorView)
        }
        return found
    }

    @Test fun hostileMarkupRendersVerbatimAndLazyListBoundsComposition() {
        val items = (0 until 600).map { i ->
            val text = when (i) {
                0 -> "<script>window.alert(1)</script>"
                1 -> "[click](javascript:alert(1))"
                2 -> "**bold** plain"
                599 -> "tail-message-599"
                else -> "row-$i"
            }
            msg("m-$i", text)
        }
        composeRule.setContent {
            MaterialTheme {
                MessagesScreen(items, input = "", onInputChange = {}, onSend = {}, onLoadOlder = {}, onRetry = {})
            }
        }
        composeRule.onNodeWithText("<script>window.alert(1)</script>").assertIsDisplayed()
        composeRule.onNodeWithText("[click](javascript:alert(1))").assertIsDisplayed()
        composeRule.onNodeWithText("**bold** plain").assertIsDisplayed()
        composeRule.onNodeWithText("tail-message-599").assertDoesNotExist()
        assertFalse("WebView must never be used for plain-text messages", hasWebView())
    }

    @Test fun failedRetryNoDeliveredClaimTouchTargetsAndLabels() {
        val retried = mutableListOf<String>()
        var loadOlder = 0; var sent = 0
        composeRule.setContent {
            MaterialTheme {
                MessagesScreen(
                    listOf(msg("f1", "retry-body", "failed", "ck-1"), msg("s1", "pending-body", "sending", "ck-2")),
                    input = "draft", onInputChange = {}, onSend = { sent++ }, onLoadOlder = { loadOlder++ },
                    onRetry = { retried.add(it.clientMsgId.orEmpty()) },
                )
            }
        }
        composeRule.onNodeWithText("Not sent — tap retry").assertIsDisplayed()
        composeRule.onNodeWithText("Sending…").assertIsDisplayed()
        composeRule.onNodeWithText("Sent", ignoreCase = false).assertDoesNotExist()
        composeRule.onNodeWithContentDescription("Retry sending message").assertIsDisplayed()
        composeRule.onNodeWithTag("retry-ck-1").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        composeRule.onNodeWithTag("send-button").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        composeRule.onNodeWithTag("load-older").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        assertEquals(listOf("ck-1"), retried); assertEquals(1, loadOlder); assertEquals(1, sent)
    }

    @Test fun dynamicFontScaleOfflineBannerAndComposerValidation() {
        val baseDensity = composeRule.activity.resources.displayMetrics.density
        val text = mutableStateOf("   ")
        var sendCount = 0
        composeRule.setContent {
            CompositionLocalProvider(LocalDensity provides Density(baseDensity, 1.5f)) {
                MaterialTheme {
                    MessagesScreen(
                        listOf(msg("long1", "A".repeat(500))), offline = true, errorText = "Connection lost",
                        input = text.value, onInputChange = { text.value = it }, onSend = { sendCount++ },
                        onLoadOlder = {}, onRetry = {},
                    )
                }
            }
        }
        composeRule.onNodeWithTag("offline-banner").assertIsDisplayed()
        composeRule.onNodeWithTag("error-banner").assertIsDisplayed()
        composeRule.onNodeWithTag("send-button").assertIsNotEnabled()
        composeRule.onNodeWithTag("composer-input").assertHeightIsAtLeast(48.dp)
            .performTextReplacement("hello at 1.5x font")
        composeRule.onNodeWithTag("send-button").assertIsEnabled().performClick()
        assertEquals(1, sendCount)
        composeRule.onNodeWithTag("composer-input").performTextReplacement("x".repeat(4001))
        composeRule.onNodeWithTag("send-button").assertIsNotEnabled()
    }

    @Test fun channelListSelectsAndUnreadBadgeTouchTarget() {
        val oId = "huoo8q3h13ntfy8shhtm5amtwo"; val dId = "h9u6oa95sjb39qstw7bt6oq9ho"
        val channels = listOf(
            ChannelRecord(oId, "b1698bmuqtr9jbi58mo5u1y4ao", "O", "Town Square", "town", "", "", 0L),
            ChannelRecord(dId, "", "D", "", "dm-bob", "", "", 0L),
        )
        var selected: String? = null
        composeRule.setContent {
            MaterialTheme {
                ChannelListScreen(channels, mapOf(dId to 4), { selected = it.id })
            }
        }
        composeRule.onNodeWithContentDescription("Channel Town Square").assertIsDisplayed()
        composeRule.onNodeWithContentDescription("Channel dm-bob").assertIsDisplayed()
        composeRule.onNodeWithText("4", useUnmergedTree = true).assertIsDisplayed()
        composeRule.onNodeWithTag("channel-row-$dId").assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        assertEquals(dId, selected)
    }
}
