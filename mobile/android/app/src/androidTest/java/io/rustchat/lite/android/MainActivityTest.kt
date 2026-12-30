package io.rustchat.lite.android

import android.os.SystemClock
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MainActivityTest {
    @get:Rule
    val composeRule = createAndroidComposeRule<MainActivity>()

    @Test
    fun loginScreenMasksPasswordAndGatesButtonsWithoutNetwork() {
        SecureSessionStore(InstrumentationRegistry.getInstrumentation().targetContext).clearAll()
        composeRule.waitUntil(5_000) { composeRule.onAllNodesWithTag("server-input").fetchSemanticsNodes().isNotEmpty() }
        composeRule.onNodeWithTag("server-input").assertIsDisplayed()
        composeRule.onNodeWithTag("username-input").assertIsDisplayed()
        composeRule.onNodeWithTag("password-login-button").assertIsNotEnabled()
        composeRule.onNodeWithTag("sso-login-button").assertIsNotEnabled()
        composeRule.onNodeWithTag("server-input").performTextInput("https://chat.example.com")
        composeRule.onNodeWithTag("username-input").performTextInput("alice")
        composeRule.onNodeWithTag("password-input").performTextInput("super-secret-pw")
        composeRule.onNodeWithTag("password-input").assert(SemanticsMatcher.expectValue(SemanticsProperties.Password, Unit))
        composeRule.onNodeWithTag("password-login-button").assertIsEnabled().assertHeightIsAtLeast(48.dp)
        composeRule.onNodeWithTag("sso-login-button").assertIsEnabled()
    }

    @Test
    fun emitsColdStartAndFirstInteractiveMarkers() {
        composeRule.waitForIdle()
        val deadline = SystemClock.elapsedRealtime() + 5_000
        var launchLog = ""

        while (SystemClock.elapsedRealtime() < deadline) {
            val descriptor = InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .executeShellCommand("logcat -d -s $LITE_LOG_TAG:I")
            launchLog = android.os.ParcelFileDescriptor.AutoCloseInputStream(descriptor)
                .bufferedReader()
                .use { it.readText() }
                .lineSequence()
                .joinToString("\n")

            val coldStart = launchLog.lineSequence()
                .lastOrNull { "LITE_COLD_START_BEGIN" in it }
            val launchId = Regex("launch_id=([0-9a-f-]{36})")
                .find(coldStart.orEmpty())
                ?.groupValues
                ?.get(1)
            if (launchId != null) {
                val launchMarkers = launchLog.lineSequence()
                    .filter { "launch_id=$launchId" in it }
                    .toList()
                val coldStarts = launchMarkers.count { "LITE_COLD_START_BEGIN" in it }
                val firstInteractive = launchMarkers.count { "LITE_FIRST_INTERACTIVE" in it }
                if (coldStarts > 0 && firstInteractive > 0) break
            }
            SystemClock.sleep(50)
        }

        val coldStart = launchLog.lineSequence().lastOrNull { "LITE_COLD_START_BEGIN" in it }
        val launchId = Regex("launch_id=([0-9a-f-]{36})")
            .find(coldStart.orEmpty())
            ?.groupValues
            ?.get(1)
        val launchMarkers = launchLog.lineSequence()
            .filter { launchId != null && "launch_id=$launchId" in it }
            .toList()
        val coldStarts = launchMarkers.filter { "LITE_COLD_START_BEGIN" in it }
        val firstInteractiveMarkers = launchMarkers.filter { "LITE_FIRST_INTERACTIVE" in it }
        val firstInteractive = firstInteractiveMarkers.firstOrNull()
        assertTrue("current process cold-start marker is missing", coldStart != null)
        assertTrue("current process first-frame marker is missing", firstInteractive != null)
        assertTrue("current process has duplicate cold-start markers", coldStarts.size == 1)
        assertTrue("current process has duplicate first-frame markers", firstInteractiveMarkers.size == 1)

        val timestampPattern = Regex("monotonic_ns=([0-9]+)")
        val coldUptime = timestampPattern.find(coldStart.orEmpty())?.groupValues?.get(1)?.toLongOrNull()
        val interactiveUptime = timestampPattern.find(firstInteractive.orEmpty())
            ?.groupValues
            ?.get(1)
            ?.toLongOrNull()
        assertTrue("cold-start marker has no monotonic timestamp", coldUptime != null)
        assertTrue("first-frame marker has no monotonic timestamp", interactiveUptime != null)
        assertTrue("first-frame timestamp does not follow cold start", interactiveUptime!! > coldUptime!!)
    }
}
