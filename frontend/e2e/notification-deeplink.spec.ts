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

async function sendLiveReply(
  token: string,
  channelId: string,
  rootId: string,
  message: string
): Promise<{ id: string; message: string }> {
  const response = await fetch(`${liveState.apiBase}/channels/${channelId}/posts`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ channel_id: channelId, message, root_post_id: rootId }),
  })
  expect(response.ok).toBeTruthy()
  return (await response.json()) as { id: string; message: string }
}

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

  test('cold-start deep link resolves on a mobile viewport and focuses the exact post', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 390, height: 844 })
    const channel = liveState.channels.random
    const message = uniqueMessage('mobile notification deep link')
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

  test('cold-start deep link focuses an older post outside the latest 50', async ({ page }) => {
    const channel = liveState.channels.random
    const message = uniqueMessage('older deep link target')
    const post = await sendLiveMessage(liveState.secondUser, channel.id, message)
    await Promise.all(
      Array.from({ length: 50 }, (_, index) =>
        sendLiveMessage(liveState.secondUser, channel.id, uniqueMessage(`filler ${index}`))
      )
    )

    await openColdStart(page, liveState.admin.token, `/channels/${channel.id}?post=${post.id}`)

    await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
      channel.display_name || channel.name,
      { timeout: 15000 }
    )
    const postElement = page.locator(`[data-message-id="${post.id}"]`)
    await expect(postElement).toBeVisible({ timeout: 15000 })
    await expect(postElement).toBeFocused({ timeout: 15000 })
    await expect(postElement).toContainText(message)
  })

  test('deep link to a thread reply opens the thread panel and focuses the exact reply', async ({
    page,
  }) => {
    const channel = liveState.channels.random
    const root = await sendLiveMessage(
      liveState.secondUser,
      channel.id,
      uniqueMessage('thread root')
    )
    const replyMessage = uniqueMessage('thread reply target')
    const reply = await sendLiveReply(liveState.admin.token, channel.id, root.id, replyMessage)

    await openColdStart(page, liveState.admin.token, `/channels/${channel.id}?post=${reply.id}`)

    await expect(page.locator('[aria-label="Breadcrumb"]')).toContainText(
      channel.display_name || channel.name,
      { timeout: 15000 }
    )
    const replyElement = page.locator(`[data-message-id="${reply.id}"]`)
    await expect(replyElement).toBeVisible({ timeout: 15000 })
    await expect(replyElement).toBeFocused({ timeout: 15000 })
    await expect(replyElement).toContainText(replyMessage)
  })
})
