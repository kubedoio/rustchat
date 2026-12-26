package io.rustchat.lite.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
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
}
