import { expect, test, type APIRequestContext } from '@playwright/test'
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

async function seedOtherTeamMessage(request: APIRequestContext, marker: string) {
  const headers = { Authorization: `Bearer ${liveState.admin.token}` }
  const teamsResponse = await request.get(`${liveState.apiBase}/teams`, { headers })
  expect(teamsResponse.ok()).toBe(true)
  const teams = (await teamsResponse.json()) as Array<{ id: string; name: string }>
  let team = teams.find(item => item.name === 'search-isolation')
  if (!team) {
    const created = await request.post(`${liveState.apiBase}/teams`, {
      headers,
      data: {
        name: 'search-isolation',
        display_name: 'Search Isolation',
        description: 'Isolation team for live search E2E',
      },
    })
    expect(created.ok()).toBe(true)
    team = (await created.json()) as { id: string; name: string }
  }

  const channelsResponse = await request.get(`${liveState.apiBase}/channels?team_id=${team.id}`, {
    headers,
  })
  expect(channelsResponse.ok()).toBe(true)
  const channels = (await channelsResponse.json()) as Array<{ id: string; name: string }>
  let channel = channels.find(item => item.name === 'search-isolation-channel')
  if (!channel) {
    const created = await request.post(`${liveState.apiBase}/channels`, {
      headers,
      data: {
        team_id: team.id,
        name: 'search-isolation-channel',
        display_name: 'Search Isolation Channel',
        channel_type: 'public',
      },
    })
    expect(created.ok()).toBe(true)
    channel = (await created.json()) as { id: string; name: string }
  }

  await sendLiveMessage(liveState.admin, channel.id, `${marker} other team result`)
}

test.describe('team-scoped search against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('searches the current team and paginates with page/per_page', async ({ page, request }) => {
    const marker = `searche2e${Date.now()}${Math.random().toString(36).slice(2, 8)}`
    const channelId = liveState.channels.general.id
    for (let index = 0; index < 21; index++) {
      await sendLiveMessage(liveState.admin, channelId, `${marker} result ${index}`)
    }
    await seedOtherTeamMessage(request, marker)

    const searchTrigger = page.locator('header button:visible').filter({ hasText: 'Search' })
    await expect(searchTrigger).toHaveCount(1)
    await searchTrigger.click()
    const input = page.locator('input[aria-label="Search messages in current team"]')
    await expect(input).toBeVisible()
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

    const results = page.getByTestId('search-result')
    await expect(results).toHaveCount(20, { timeout: 15000 })
    await expect(page.getByText('Showing 20 results')).toBeVisible()
    await expect(results.filter({ hasText: 'other team result' })).toHaveCount(0)

    const loadMore = page.getByRole('button', { name: /load more/i })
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

    await expect(results).toHaveCount(21, { timeout: 15000 })
    await expect(page.getByText('Showing 21 results')).toBeVisible()
    await expect(page.getByText('Team-scoped search · 21 loaded')).toBeVisible()
    await expect(page.getByText('End of results')).toBeVisible()
    await expect(loadMore).toHaveCount(0)
    await expect(results.filter({ hasText: 'other team result' })).toHaveCount(0)
  })
})
