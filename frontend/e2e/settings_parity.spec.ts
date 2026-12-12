import { expect, test, type Locator, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  resetLiveAppearance,
  resetLivePreferences,
  type LiveState,
} from './support/live'

/**
 * Settings parity snapshots against the real preferences API.
 *
 * The second live user is the stable account for this spec: its display name is
 * seeded deterministically by global setup, and the preferences are reset to a
 * known baseline over the real API before the snapshots are captured.
 */

const BASELINE_PREFERENCES: Record<string, unknown> = {
  notify_desktop: 'mentions',
  notify_push: 'mentions',
  notify_email: 'true',
  notify_sounds: true,
  dnd_enabled: false,
  dnd_start_time: null,
  dnd_end_time: null,
  dnd_days: '',
  message_display: 'standard',
  sidebar_behavior: 'default',
  time_format: '24h',
  mention_keywords: ['@adam', '@channel', '@all', '@here'],
  collapsed_reply_threads: false,
  use_military_time: true,
  teammate_name_display: 'full_name',
  availability_status_visible: true,
  show_last_active_time: true,
  timezone: 'Europe/Berlin',
  link_previews_enabled: true,
  image_previews_enabled: true,
  click_to_reply: true,
  channel_display_mode: 'full',
  quick_reactions_enabled: true,
  emoji_picker_enabled: true,
  language: 'en',
  group_unread_channels: 'never',
  limit_visible_dms_gms: '40',
  send_on_ctrl_enter: true,
  enable_post_formatting: true,
  enable_join_leave_messages: true,
  enable_performance_debugging: false,
  unread_scroll_position: 'last',
  sync_drafts: true,
}

let liveState: LiveState

async function openSettingsFromUserMenu(page: Page): Promise<Locator> {
  const avatarTrigger = page.getByTestId('user-menu-trigger')
  await expect(avatarTrigger).toBeVisible({ timeout: 30000 })
  await avatarTrigger.click()

  const profileButton = page.getByRole('button', { name: 'Profile' })
  await expect(profileButton).toBeVisible({ timeout: 10000 })
  await profileButton.click()

  const settingsModal = page.locator('div[role="dialog"] > div.relative').first()
  await expect(settingsModal).toBeVisible({ timeout: 10000 })

  await page.addStyleTag({
    content:
      '*,:before,:after{animation:none!important;transition:none!important;caret-color:transparent!important;}',
  })

  return settingsModal
}

async function waitForPreferencesFetch(page: Page): Promise<void> {
  await page.waitForResponse(
    response =>
      response.request().method() === 'GET' &&
      response.url().includes('/users/me/preferences') &&
      response.ok(),
    { timeout: 15000 }
  )
}

async function assertTabScreenshot(
  page: Page,
  modal: Locator,
  tabName: string,
  filename: string,
  readyText: string,
  waitForFetch = true
) {
  const fetchesPreferences = ['Notifications', 'Display', 'Sidebar', 'Advanced'].includes(tabName)

  if (fetchesPreferences && waitForFetch) {
    const response = waitForPreferencesFetch(page)
    await page.getByRole('button', { name: tabName }).first().click()
    await response
  } else {
    await page.getByRole('button', { name: tabName }).first().click()
  }

  await expect(page.getByText(readyText, { exact: false }).first()).toBeVisible({ timeout: 15000 })

  await expect(modal).toHaveScreenshot(filename, {
    animations: 'disabled',
    caret: 'hide',
    maxDiffPixelRatio: 0.015,
  })
}

test.describe('Settings parity against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await resetLivePreferences(liveState.secondUser, BASELINE_PREFERENCES)
    await resetLiveAppearance(liveState.secondUser, {
      theme: 'light',
      font: 'ibm-plex-sans',
      fontSize: 14,
    })
    await openLiveApp(page, liveState.secondUser.token)
  })

  test('capture settings parity surfaces', async ({ page }) => {
    await page.setViewportSize({ width: 1512, height: 982 })

    const modal = await openSettingsFromUserMenu(page)

    await assertTabScreenshot(
      page,
      modal,
      'Notifications',
      'settings-notifications.png',
      'Mentions, direct messages, and group messages',
      false
    )
    await assertTabScreenshot(page, modal, 'Display', 'settings-display.png', 'Show full name')
    await assertTabScreenshot(page, modal, 'Sidebar', 'settings-sidebar.png', '40 direct messages')
    await assertTabScreenshot(page, modal, 'Advanced', 'settings-advanced.png', 'Last viewed post')
    await assertTabScreenshot(page, modal, 'Calls', 'settings-calls.png', 'Calls Settings')
  })
})
