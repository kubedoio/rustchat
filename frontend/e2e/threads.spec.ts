import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
  uniqueMessage,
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

test.describe('Threads mobile UX against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('shows participants, replies once, and toggles follow from the thread list', async ({
    page,
  }) => {
    const root = uniqueMessage('mobile thread root')
    await sendRootMessage(page, root)

    const row = page.locator('[data-message-id]').filter({ hasText: root }).first()
    await row.hover()
    await row.getByTitle('Reply in thread').click({ force: true })

    const participants = page.getByTestId('thread-participants')
    await expect(participants).toBeVisible({ timeout: 15000 })
    await expect(participants).toContainText(liveState.admin.username)

    const toggle = page.getByTestId('thread-follow-toggle')
    await expect(toggle).toBeVisible()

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

    // Threads are reachable from the shell header; opening an item re-opens the thread.
    await page.getByTestId('threads-button').click()
    const list = page.getByTestId('thread-list-panel')
    await expect(list).toBeVisible({ timeout: 15000 })
    const item = list.locator('[data-thread-id]').filter({ hasText: root }).first()
    await expect(item).toBeVisible({ timeout: 15000 })
    await item.click()
    await expect(page.getByTestId('thread-participants')).toBeVisible({ timeout: 15000 })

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
