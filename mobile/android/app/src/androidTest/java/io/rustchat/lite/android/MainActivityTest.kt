package io.rustchat.lite.android

import android.os.Process
import android.os.SystemClock
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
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
    fun normalizesMattermostIdThroughRustFfi() {
        composeRule.onNodeWithTag("normalize-id").performClick()
        composeRule.onNodeWithTag("normalized-id")
            .assertIsDisplayed()
            .assertTextContains("ne9rk39eucjp8jnsejubef4yyy", substring = true)
    }

    @Test
    fun emitsColdStartAndFirstInteractiveMarkers() {
        composeRule.waitForIdle()
        val launchId = LiteStartupMarkers.launchId
            ?: throw AssertionError("current process has no launch ID")
        val expectedLaunch = "launch_id=$launchId"
        val pid = Process.myPid()
        val deadline = SystemClock.elapsedRealtime() + 5_000
        var launchLog = ""

        while (SystemClock.elapsedRealtime() < deadline) {
            val descriptor = InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .executeShellCommand("logcat -d --pid=$pid -s $LITE_LOG_TAG:I")
            launchLog = android.os.ParcelFileDescriptor.AutoCloseInputStream(descriptor)
                .bufferedReader()
                .use { it.readText() }
                .lineSequence()
                .filter { expectedLaunch in it }
                .joinToString("\n")

            if ("LITE_FIRST_INTERACTIVE" in launchLog) break
            SystemClock.sleep(50)
        }

        val coldStart = launchLog.lineSequence().firstOrNull { "LITE_COLD_START_BEGIN" in it }
        val firstInteractive = launchLog.lineSequence().firstOrNull { "LITE_FIRST_INTERACTIVE" in it }
        assertTrue("current process cold-start marker is missing", coldStart != null)
        assertTrue("current process first-frame marker is missing", firstInteractive != null)

        val uptimePattern = Regex("uptime_s=([0-9]+(?:\\.[0-9]+)?)")
        val coldUptime = uptimePattern.find(coldStart.orEmpty())?.groupValues?.get(1)?.toDoubleOrNull()
        val interactiveUptime = uptimePattern.find(firstInteractive.orEmpty())
            ?.groupValues
            ?.get(1)
            ?.toDoubleOrNull()
        assertTrue("cold-start marker has no monotonic timestamp", coldUptime != null)
        assertTrue("first-frame marker has no monotonic timestamp", interactiveUptime != null)
        assertTrue("first-frame timestamp does not follow cold start", interactiveUptime!! > coldUptime!!)
    }
}
