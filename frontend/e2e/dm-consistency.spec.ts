import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  sendLiveMessage,
  setLiveUserStatus,
  uniqueMessage,
  type LiveState,
} from './support/live'

/**
 * DM Consistency E2E Tests
 *
 * Verifies that a real DM contact's presence and custom status are rendered
 * consistently across three surfaces:
 * 1. DM sidebar row
 * 2. Channel info panel (right sidebar)
 * 3. User profile modal
 *
 * The contact state is changed through the public status API, and the final
 * test proves the live WebSocket reconnect snapshot carries the new state.
 */

const INITIAL_STATUS = {
  presence: 'away',
  text: 'In a meeting',
  emoji: '📅',
}

let liveState: LiveState
let fixtureMessage: string

async function openDm(page: Page) {
  const row = page.locator(`[data-testid="dm-sidebar-row"][data-channel-id="${liveState.dm.id}"]`)
  await expect(row).toBeVisible({ timeout: 30000 })
  await row.click()
  await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
    liveState.secondUser.displayName,
    { timeout: 15000 }
  )
  return row
}

async function openChannelInfo(page: Page): Promise<void> {
  await page.click('[data-testid="channel-header-menu"]')
  await page.click('[data-testid="channel-details-button"]')
  await expect(page.locator('[data-testid="channel-info-presence"]')).toBeVisible({
    timeout: 15000,
  })
}

async function openProfileFromNewestMessage(page: Page, message: string): Promise<void> {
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

test.describe('DM Status Consistency against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async () => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    fixtureMessage = uniqueMessage('dm-consistency fixture')
    await setLiveUserStatus(liveState.secondUser, INITIAL_STATUS)
    await sendLiveMessage(liveState.secondUser, liveState.dm.id, fixtureMessage)
  })

  test('sidebar, info panel, and profile modal agree on presence and status', async ({ page }) => {
    await openLiveApp(page, liveState.admin.token)
    const dmRow = await openDm(page)

    const sidebarStatus = dmRow.locator('[data-testid="dm-sidebar-status"]')
    await expect(sidebarStatus).toContainText(INITIAL_STATUS.text)

    await openChannelInfo(page)
    const infoPresence = page.locator('[data-testid="channel-info-presence"]')
    await expect(infoPresence).toContainText('Away', { timeout: 15000 })
    const infoCustomStatus = page.locator('[data-testid="channel-info-custom-status"]')
    await expect(infoCustomStatus).toContainText(INITIAL_STATUS.text)

    const infoPresenceText = ((await infoPresence.textContent()) || '').trim()
    const infoCustomText = ((await infoCustomStatus.textContent()) || '').trim()

    await openProfileFromNewestMessage(page, fixtureMessage)

    const profilePresence = page.locator('[data-testid="profile-modal-presence"]')
    const profileCustomStatus = page.locator('[data-testid="profile-modal-custom-status"]')
    await expect(profilePresence).toContainText('Away', { timeout: 15000 })
    await expect(profileCustomStatus).toContainText(INITIAL_STATUS.text)

    const profilePresenceText = ((await profilePresence.textContent()) || '').trim()
    const profileCustomText = ((await profileCustomStatus.textContent()) || '').trim()

    expect(profilePresenceText.toLowerCase()).toBe(infoPresenceText.toLowerCase())
    expect(profileCustomText).toBe(infoCustomText)
    await expect(sidebarStatus).toContainText(INITIAL_STATUS.text)

    await page.click('[data-testid="profile-modal-close"]')
    await expect(page.locator('[data-testid="profile-modal-status"]')).not.toBeVisible()
  })

  test('status state survives a real websocket reconnect', async ({ page }) => {
    await openLiveApp(page, liveState.admin.token)
    const dmRow = await openDm(page)

    const sidebarStatus = dmRow.locator('[data-testid="dm-sidebar-status"]')
    await expect(sidebarStatus).toContainText(INITIAL_STATUS.text)

    await openChannelInfo(page)
    const infoPresence = page.locator('[data-testid="channel-info-presence"]')
    const infoCustomStatus = page.locator('[data-testid="channel-info-custom-status"]')
    await expect(infoPresence).toContainText('Away', { timeout: 15000 })
    await expect(infoCustomStatus).toContainText(INITIAL_STATUS.text)

    const helperAvailable = await page.evaluate(
      () => typeof window.__RUSTCHAT_E2E__?.disconnectWebSocket === 'function'
    )
    expect(helperAvailable).toBe(true)

    await page.evaluate(() => window.__RUSTCHAT_E2E__!.disconnectWebSocket())
    await expect(page.locator('[data-testid="connection-status-bar"]')).toBeVisible({
      timeout: 15000,
    })

    // Change the contact while the admin socket is down. The reconnect snapshot
    // must carry the new presence/custom status without a manual page reload.
    const updatedStatus = {
      presence: 'dnd',
      text: 'Heads down',
      emoji: '🚫',
    }
    await setLiveUserStatus(liveState.secondUser, updatedStatus)

    await page.evaluate(() => window.__RUSTCHAT_E2E__!.reconnectWebSocket())
    await expect(
      page.locator('[data-testid="connection-indicator"][data-status="connected"]')
    ).toBeVisible({ timeout: 30000 })

    await expect(infoPresence).toContainText('Do not disturb', { timeout: 15000 })
    await expect(infoCustomStatus).toContainText(updatedStatus.text, { timeout: 15000 })
    await expect(sidebarStatus).toContainText(updatedStatus.text, { timeout: 15000 })

    const infoPresenceText = ((await infoPresence.textContent()) || '').trim()
    const infoCustomText = ((await infoCustomStatus.textContent()) || '').trim()

    await openProfileFromNewestMessage(page, fixtureMessage)

    const profilePresence = page.locator('[data-testid="profile-modal-presence"]')
    const profileCustomStatus = page.locator('[data-testid="profile-modal-custom-status"]')
    await expect(profilePresence).toContainText('Do not disturb', { timeout: 15000 })
    await expect(profileCustomStatus).toContainText(updatedStatus.text)

    const profilePresenceText = ((await profilePresence.textContent()) || '').trim()
    const profileCustomText = ((await profileCustomStatus.textContent()) || '').trim()

    expect(profilePresenceText.toLowerCase()).toBe(infoPresenceText.toLowerCase())
    expect(profileCustomText).toBe(infoCustomText)
    await expect(sidebarStatus).toContainText(updatedStatus.text)
  })
})
