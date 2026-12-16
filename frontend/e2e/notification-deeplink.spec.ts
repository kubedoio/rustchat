import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  seedStoredToken,
  sendLiveMessage,
  uniqueMessage,
  waitForLiveHelpers,
  type LiveState,
} from './support/live'

async function openColdStart(page: Page, token: string, url: string): Promise<void> {
  await seedStoredToken(page, token)
  await page.goto(url)
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
  await waitForLiveHelpers(page)
  await expect(page.locator('[aria-label="Message composer"]')).toBeVisible({ timeout: 30000 })
  await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
}

let liveState: LiveState

test.describe('Notification deep links against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(() => {
    clearLiveRateLimits()
    liveState = loadLiveState()
  })

  test('cold-start deep link opens the target channel and focuses the exact post', async ({
    page,
  }) => {
    const channel = liveState.channels.random
    const message = uniqueMessage('notification deep link')
    const post = await sendLiveMessage(liveState.secondUser, channel.id, message)

    await openColdStart(page, liveState.admin.token, `/channels/${channel.id}?post=${post.id}`)

    await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
      channel.display_name || channel.name,
      { timeout: 15000 }
    )
    const postElement = page.locator(`[data-message-id="${post.id}"]`)
    await expect(postElement).toBeVisible({ timeout: 15000 })
    await expect(postElement).toBeFocused({ timeout: 15000 })
    await expect(postElement).toHaveAttribute('data-deep-link-highlighted', 'true')
    await expect(postElement).toContainText(message)
  })
})
