import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  seedStoredToken,
  selectLiveChannel,
  uniqueMessage,
  waitForLiveHelpers,
  type LiveState,
} from './support/live'

test.use({ viewport: { width: 390, height: 844 } })

let liveState: LiveState

async function sendRootMessage(page: Page, text: string) {
  const input = page.locator('[aria-label="Message composer"]')
  const created = page.waitForResponse(
    response =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/channels/${liveState.channels.general.id}/posts`),
    { timeout: 15000 }
  )
  await input.fill(text)
  await input.press('Enter')
  const response = await created
  expect(response.ok(), `create-post failed with HTTP ${response.status()}`).toBe(true)
  await expect(page.getByText(text, { exact: true })).toBeVisible({ timeout: 15000 })
}

async function expectNoHorizontalOverflow(page: Page) {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth
  )
  expect(overflow).toBeLessThanOrEqual(0)
}

test.describe('Threads mobile UX against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await seedStoredToken(page, liveState.admin.token)
    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await waitForLiveHelpers(page)
    await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
    const generalChannel = page.locator(`[data-channel-id="${liveState.channels.general.id}"]`)
    if (!(await generalChannel.isVisible())) {
      await page.getByRole('button', { name: 'Toggle navigation menu' }).click()
    }
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('shows participants, replies once, and toggles follow from the thread list', async ({
    page,
  }) => {
    const root = uniqueMessage('mobile thread root')
    await sendRootMessage(page, root)

    const row = page.locator('[data-message-id]').filter({ hasText: root }).first()
    // T4a dependency: MessageItem exposes its reply action only on hover, so
    // touch-only devices cannot open an empty root thread here. This pointer
    // hover setup is not touch coverage; the header -> thread list path below
    // is the touch-safe path exercised at the mobile viewport.
    await row.hover()
    await row.getByTitle('Reply in thread').click()

    const participants = page.getByTestId('thread-participants')
    await expect(participants).toBeVisible({ timeout: 15000 })
    await expect(participants).toContainText(liveState.admin.username)
    await expectNoHorizontalOverflow(page)

    const toggle = page.getByTestId('thread-follow-toggle')
    await expect(toggle).toBeVisible()
    for (const control of [
      toggle,
      page.getByLabel('Send reply'),
      page.getByTestId('threads-button'),
    ]) {
      const box = await control.boundingBox()
      expect(box?.height).toBeGreaterThanOrEqual(44)
      expect(box?.width).toBeGreaterThanOrEqual(44)
    }

    const reply = uniqueMessage('mobile thread reply')
    await page.getByLabel('Reply to thread').fill(reply)
    const replyPosted = page.waitForResponse(
      response =>
        response.request().method() === 'POST' && response.url().endsWith('/api/v4/posts'),
      { timeout: 15000 }
    )
    await page.getByLabel('Send reply').click()
    const replyResponse = await replyPosted
    expect(replyResponse.ok(), `create reply failed with HTTP ${replyResponse.status()}`).toBe(true)
    // Strict mode: optimistic reply + WS echo must resolve to exactly one row.
    await expect(page.getByText(reply, { exact: true })).toHaveCount(1, { timeout: 15000 })

    if ((await toggle.innerText()).trim() === 'Following') {
      const unfollowed = page.waitForResponse(
        response =>
          response.request().method() === 'DELETE' && response.url().includes('/following'),
        { timeout: 15000 }
      )
      await toggle.click()
      expect((await unfollowed).ok()).toBe(true)
      await expect(toggle).toHaveText('Follow')
    }

    const followed = page.waitForResponse(
      response => response.request().method() === 'PUT' && response.url().includes('/following'),
      { timeout: 15000 }
    )
    await toggle.click()
    expect((await followed).ok()).toBe(true)
    await expect(toggle).toHaveText('Following')

    // On mobile the thread panel overlays the shell header, so close it first to
    // reach the Threads button; opening an item re-opens the thread.
    await page.getByRole('button', { name: 'Close sidebar' }).click()
    await expect(page.getByTestId('thread-follow-toggle')).toHaveCount(0)
    await page.getByTestId('threads-button').click()
    const list = page.getByTestId('thread-list-panel')
    await expect(list).toBeVisible({ timeout: 15000 })
    await expectNoHorizontalOverflow(page)
    const item = list.locator('[data-thread-id]').filter({ hasText: root }).first()
    await expect(item).toBeVisible({ timeout: 15000 })
    const itemBox = await item.boundingBox()
    expect(itemBox?.height).toBeGreaterThanOrEqual(44)
    // Backend mark-read upserts following=true, so wait for it before unfollowing.
    const markRead = page.waitForResponse(
      response =>
        response.request().method() === 'PUT' &&
        response.url().includes('/threads/') &&
        response.url().includes('/read/'),
      { timeout: 15000 }
    )
    await item.click()
    const markReadResponse = await markRead
    expect(markReadResponse.ok()).toBe(true)
    await expect(page.getByTestId('thread-participants')).toBeVisible({ timeout: 15000 })
    await expectNoHorizontalOverflow(page)

    const reopenedToggle = page.getByTestId('thread-follow-toggle')
    await expect(reopenedToggle).toHaveText('Following')
    const unfollowed = page.waitForResponse(
      response => response.request().method() === 'DELETE' && response.url().includes('/following'),
      { timeout: 15000 }
    )
    await reopenedToggle.click()
    expect((await unfollowed).ok()).toBe(true)
    await expect(reopenedToggle).toHaveText('Follow')
  })
})
