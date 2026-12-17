import { expect, test } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  markAllLiveRead,
  openLiveApp,
  selectLiveChannel,
  sendLiveMessage,
  uniqueMessage,
  type LiveState,
} from './support/live'

let liveState: LiveState

test.describe('Channels, unread and mention state against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test('derives live mention badges from the server and clears unreads on read, refresh and mark-all', async ({
    page,
  }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    const randomId = liveState.channels.random.id
    const channelUnreadPath = `/api/v4/channels/${randomId}/unread`
    const markReadPath = `/api/v1/channels/${randomId}/members/me/read`
    const overviewPath = '/api/v1/unreads/overview'
    const markAllPath = '/api/v1/unreads/mark_all_read'

    await markAllLiveRead(liveState.secondUser)
    await openLiveApp(page, liveState.secondUser.token)
    await selectLiveChannel(page, liveState.channels.general)
    const row = page.locator(`[data-channel-id="${randomId}"]`)
    await expect(row).toBeVisible({ timeout: 30000 })

    const unreadResponsePromise = page.waitForResponse(
      response =>
        response.request().method() === 'GET' &&
        new URL(response.url()).pathname === channelUnreadPath
    )
    await sendLiveMessage(
      liveState.admin,
      randomId,
      `@${liveState.secondUser.username} ${uniqueMessage('mention live')}`
    )
    const unreadResponse = await unreadResponsePromise
    expect(unreadResponse.ok()).toBe(true)
    const unreadBody = (await unreadResponse.json()) as { mention_count?: number }
    expect(unreadBody.mention_count).toBe(1)
    const mentionBadge = row.locator('.bg-danger')
    await expect(mentionBadge).toHaveText('1', { timeout: 15000 })

    const markReadResponsePromise = page.waitForResponse(
      response =>
        response.request().method() === 'POST' && new URL(response.url()).pathname === markReadPath
    )
    await row.click()
    const markReadResponse = await markReadResponsePromise
    expect(markReadResponse.ok()).toBe(true)
    await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
      liveState.channels.random.display_name,
      { timeout: 15000 }
    )

    await selectLiveChannel(page, liveState.channels.general)
    await expect(row.locator('.bg-danger')).toHaveCount(0)
    await expect(row.locator('.w-2.h-2.rounded-full')).toHaveCount(0)
    await expect(row.locator('button[title="Mark as read"]')).toHaveCount(0)

    const overviewResponsePromise = page.waitForResponse(
      response =>
        response.request().method() === 'GET' && new URL(response.url()).pathname === overviewPath
    )
    await page.evaluate(() => window.__RUSTCHAT_E2E__!.refreshUnreadCounts())
    const overviewResponse = await overviewResponsePromise
    expect(overviewResponse.ok()).toBe(true)
    const overview = (await overviewResponse.json()) as {
      channels?: Array<{ channel_id: string; unread_count?: number }>
    }
    const randomOverview = overview.channels?.find(channel => channel.channel_id === randomId)
    expect(randomOverview?.unread_count ?? 0).toBe(0)
    await expect(row.locator('.bg-danger')).toHaveCount(0)
    await expect(row.locator('button[title="Mark as read"]')).toHaveCount(0)

    await sendLiveMessage(
      liveState.admin,
      randomId,
      `@${liveState.secondUser.username} ${uniqueMessage('mention mark-all')}`
    )
    await expect(row.locator('.bg-danger')).toBeVisible({ timeout: 15000 })
    await expect(row.locator('button[title="Mark as read"]')).toBeVisible()

    const markAllResponsePromise = page.waitForResponse(
      response =>
        response.request().method() === 'POST' && new URL(response.url()).pathname === markAllPath
    )
    await page.getByRole('button', { name: 'Mark all as read' }).click()
    const markAllResponse = await markAllResponsePromise
    expect(markAllResponse.ok()).toBe(true)
    await expect(row.locator('.bg-danger')).toHaveCount(0)
    await expect(row.locator('.w-2.h-2.rounded-full')).toHaveCount(0)
    await expect(row.locator('button[title="Mark as read"]')).toHaveCount(0)

    const overviewAfterAllPromise = page.waitForResponse(
      response =>
        response.request().method() === 'GET' && new URL(response.url()).pathname === overviewPath
    )
    await page.evaluate(() => window.__RUSTCHAT_E2E__!.refreshUnreadCounts())
    const overviewAfterAll = await overviewAfterAllPromise
    expect(overviewAfterAll.ok()).toBe(true)
    const afterAllBody = (await overviewAfterAll.json()) as {
      channels?: Array<{ channel_id: string; unread_count?: number }>
    }
    const afterAllChannel = afterAllBody.channels?.find(channel => channel.channel_id === randomId)
    expect(afterAllChannel?.unread_count ?? 0).toBe(0)
    await expect(row.locator('.bg-danger')).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Mark all as read' })).toHaveCount(0)
  })
})
