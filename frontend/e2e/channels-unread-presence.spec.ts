import { expect, test, type APIRequestContext, type Page, type Response } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  markAllLiveRead,
  openLiveApp,
  selectLiveChannel,
  sendLiveMessage,
  setLiveUserStatus,
  uniqueMessage,
  type LiveState,
} from './support/live'

let liveState: LiveState

async function updateLiveUserStatus(
  request: APIRequestContext,
  token: string,
  body: Record<string, unknown>
): Promise<void> {
  const response = await request.put(`${liveState.apiBase}/users/me/status`, {
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
    },
    data: body,
  })
  if (!response.ok()) {
    const text = await response.text().catch(() => '')
    throw new Error(`live API PUT /users/me/status failed: HTTP ${response.status()} ${text}`)
  }
}

async function createLivePublicChannel(
  request: APIRequestContext,
  token: string,
  name: string,
  displayName: string
): Promise<{ id: string; display_name: string }> {
  const response = await request.post(`${liveState.apiBase}/channels`, {
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
    },
    data: {
      team_id: liveState.team.id,
      name,
      display_name: displayName,
      channel_type: 'public',
    },
  })
  if (!response.ok()) {
    const text = await response.text().catch(() => '')
    throw new Error(`live API POST /channels failed: HTTP ${response.status()} ${text}`)
  }
  return (await response.json()) as { id: string; display_name: string }
}

async function openLiveDm(page: Page) {
  const row = page.locator(`[data-testid="dm-sidebar-row"][data-channel-id="${liveState.dm.id}"]`)
  await expect(row).toBeVisible({ timeout: 30000 })
  await row.click()
  await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
    liveState.secondUser.displayName,
    { timeout: 15000 }
  )
  return row
}

async function openLiveChannelInfo(page: Page): Promise<void> {
  await page.click('[data-testid="channel-header-menu"]')
  await page.click('[data-testid="channel-details-button"]')
  await expect(page.locator('[data-testid="channel-info-presence"]')).toBeVisible({
    timeout: 15000,
  })
}

async function openLiveProfileFromMessage(page: Page, message: string): Promise<void> {
  const content = page.locator('.message-content', { hasText: message })
  await expect(content).toBeVisible({ timeout: 15000 })
  const avatar = content
    .locator('xpath=ancestor::div[contains(@class,"flex items-start")][1]')
    .locator('[data-testid="message-avatar"]')
    .first()
  await avatar.click()
  await expect(page.locator('[data-testid="profile-modal-presence"]')).toBeVisible({
    timeout: 15000,
  })
}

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

  test('hydrates channel lifecycle membership live for the authenticated user without reload', async ({
    page,
    request,
  }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    const suffix = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
    const adminChannelName = `live-hydrate-${suffix}`
    const adminDisplayName = `Live Hydrate ${suffix}`
    const ownChannelName = `live-hydrate-own-${suffix}`
    const ownDisplayName = `Live Hydrate Own ${suffix}`
    const cleanup: Array<{ id: string; token: string }> = []

    await openLiveApp(page, liveState.secondUser.token)
    await selectLiveChannel(page, liveState.channels.general)

    type ChannelLookup = { path: string; status: number; url: string }
    const lookups: ChannelLookup[] = []
    const collectLookup = (response: Response) => {
      if (response.request().method() !== 'GET') return
      const url = new URL(response.url())
      if (!/^\/api\/v4\/channels\/[^/]+(?:\/members\/me)?$/.test(url.pathname)) return
      lookups.push({ path: url.pathname, status: response.status(), url: response.url() })
    }
    page.on('response', collectLookup)

    try {
      const created = await createLivePublicChannel(
        request,
        liveState.admin.token,
        adminChannelName,
        adminDisplayName
      )
      cleanup.push({ id: created.id, token: liveState.admin.token })
      const channelPath = `/api/v4/channels/${created.id}`
      const memberPath = `/api/v4/channels/${created.id}/members/me`
      // The public channel_created broadcast reaches the team, but the logged-in
      // user is not a member yet so authoritative hydration must not add it.
      await expect
        .poll(
          () =>
            lookups.some(lookup => lookup.path === channelPath && lookup.status === 403) &&
            lookups.some(lookup => lookup.path === memberPath && lookup.status === 403),
          { timeout: 15000, message: `expected 403 hydration lookups for ${created.id}` }
        )
        .toBe(true)
      const nonMemberRow = page.locator(`[data-channel-id="${created.id}"]`)
      await expect(nonMemberRow).toHaveCount(0)

      const ownCreated = await createLivePublicChannel(
        request,
        liveState.secondUser.token,
        ownChannelName,
        ownDisplayName
      )
      cleanup.push({ id: ownCreated.id, token: liveState.secondUser.token })
      const ownChannelPath = `/api/v4/channels/${ownCreated.id}`
      const ownMemberPath = `/api/v4/channels/${ownCreated.id}/members/me`
      await expect
        .poll(
          () =>
            lookups.some(lookup => lookup.path === ownChannelPath && lookup.status === 200) &&
            lookups.some(lookup => lookup.path === ownMemberPath && lookup.status === 200),
          { timeout: 15000, message: `expected 200 hydration lookups for ${ownCreated.id}` }
        )
        .toBe(true)
      const ownRow = page.locator(`[data-channel-id="${ownCreated.id}"]`)
      await expect(ownRow).toBeVisible({ timeout: 15000 })
      await expect(ownRow).toContainText(ownDisplayName)
    } finally {
      page.off('response', collectLookup)
      for (const { id, token } of cleanup) {
        try {
          const response = await request.delete(`${liveState.apiBase}/channels/${id}`, {
            headers: { Authorization: `Bearer ${token}` },
          })
          if (!response.ok()) {
            console.warn(`[live-e2e] failed to delete channel ${id}: HTTP ${response.status()}`)
          }
        } catch (error) {
          console.warn(`[live-e2e] failed to delete channel ${id}`, error)
        }
      }
    }
  })

  test('preserves custom status on presence-only updates and clears it live without reload', async ({
    page,
    request,
  }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    const suffix = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
    const initialText = `Live status ${suffix}`
    const fixtureMessage = uniqueMessage('channels-presence fixture')
    try {
      await setLiveUserStatus(liveState.secondUser, {
        presence: 'away',
        text: initialText,
        emoji: '📅',
      })
      await sendLiveMessage(liveState.secondUser, liveState.dm.id, fixtureMessage)

      await openLiveApp(page, liveState.admin.token)
      const dmRow = await openLiveDm(page)
      const sidebarStatus = dmRow.locator('[data-testid="dm-sidebar-status"]')
      await expect(sidebarStatus).toContainText(initialText, { timeout: 15000 })

      await openLiveChannelInfo(page)
      const infoPresence = page.locator('[data-testid="channel-info-presence"]')
      const infoCustomStatus = page.locator('[data-testid="channel-info-custom-status"]')
      await expect(infoPresence).toContainText('Away', { timeout: 15000 })
      await expect(infoCustomStatus).toContainText(initialText)

      await openLiveProfileFromMessage(page, fixtureMessage)
      await expect(page.locator('[data-testid="profile-modal-presence"]')).toContainText('Away', {
        timeout: 15000,
      })
      await expect(page.locator('[data-testid="profile-modal-custom-status"]')).toContainText(
        initialText
      )
      await page.click('[data-testid="profile-modal-close"]')
      await expect(page.locator('[data-testid="profile-modal-status"]')).not.toBeVisible()

      // Presence-only update carries no custom status fields. The cached custom
      // status must survive while presence updates live.
      await updateLiveUserStatus(request, liveState.secondUser.token, { status: 'dnd' })
      await expect(infoPresence).toContainText('Do not disturb', { timeout: 15000 })
      await expect(infoCustomStatus).toContainText(initialText)
      await expect(sidebarStatus).toContainText(initialText)

      await openLiveProfileFromMessage(page, fixtureMessage)
      await expect(page.locator('[data-testid="profile-modal-presence"]')).toContainText(
        'Do not disturb',
        { timeout: 15000 }
      )
      await expect(page.locator('[data-testid="profile-modal-custom-status"]')).toContainText(
        initialText
      )
      await page.click('[data-testid="profile-modal-close"]')

      // Explicit clear removes the custom status live across all surfaces.
      await updateLiveUserStatus(request, liveState.secondUser.token, {
        status: 'away',
        clear: true,
      })
      await expect(infoPresence).toContainText('Away', { timeout: 15000 })
      await expect(infoCustomStatus).toHaveCount(0, { timeout: 15000 })
      await expect(sidebarStatus).not.toContainText(initialText)
      await expect(sidebarStatus).toContainText('Away')

      await openLiveProfileFromMessage(page, fixtureMessage)
      await expect(page.locator('[data-testid="profile-modal-presence"]')).toContainText('Away', {
        timeout: 15000,
      })
      await expect(page.locator('[data-testid="profile-modal-custom-status"]')).toHaveCount(0)
      await page.click('[data-testid="profile-modal-close"]')
    } finally {
      try {
        await updateLiveUserStatus(request, liveState.secondUser.token, {
          status: 'online',
          clear: true,
        })
      } catch (error) {
        console.warn('[live-e2e] failed to reset second user status', error)
      }
    }
  })
})
