import { expect, test } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
  sendLiveMessage,
  type LiveState,
} from './support/live'

let liveState: LiveState

test.describe('team-scoped search against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('searches the current team and paginates with page/per_page', async ({ page }) => {
    const marker = `searche2e${Date.now()}${Math.random().toString(36).slice(2, 8)}`
    const channelId = liveState.channels.general.id
    for (let index = 0; index < 21; index++) {
      await sendLiveMessage(liveState.admin, channelId, `${marker} result ${index}`)
    }

    await page
      .getByRole('button', { name: /Search/ })
      .first()
      .click()
    const dialog = page.getByRole('dialog', { name: 'Search messages in current team' })
    await expect(dialog).toBeVisible()
    const input = dialog.getByRole('textbox', { name: 'Search messages in current team' })
    const searchUrl = `/api/v4/teams/${liveState.team.id}/posts/search`
    const firstResponsePromise = page.waitForResponse(
      response => response.request().method() === 'POST' && response.url().endsWith(searchUrl)
    )

    await input.fill(marker)
    const firstResponse = await firstResponsePromise
    expect(firstResponse.ok()).toBe(true)
    expect(firstResponse.request().postDataJSON()).toEqual({
      terms: marker,
      page: 0,
      per_page: 20,
    })
    expect((await firstResponse.json()).order).toHaveLength(20)

    const loadMore = dialog.getByRole('button', { name: /load more/i })
    await expect(loadMore).toBeVisible({ timeout: 15000 })
    const secondResponsePromise = page.waitForResponse(
      response => response.request().method() === 'POST' && response.url().endsWith(searchUrl)
    )
    await loadMore.click()
    const secondResponse = await secondResponsePromise
    expect(secondResponse.ok()).toBe(true)
    expect(secondResponse.request().postDataJSON()).toEqual({
      terms: marker,
      page: 1,
      per_page: 20,
    })
    expect((await secondResponse.json()).order).toHaveLength(1)
    await expect(dialog.getByRole('status')).toHaveText('End of results')
  })
})
