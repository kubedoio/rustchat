import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  livePostCount,
  loadLiveState,
  markAllLiveRead,
  openLiveApp,
  selectLiveChannel,
  sendLiveMessage,
  uniqueMessage,
  type LiveState,
} from './support/live'

/**
 * WebSocket Disconnection UX E2E Tests
 *
 * Tests the progressive disconnection UI states against the real backend:
 * 1. Reconnecting (< 5s): amber banner, auto-retry, dimmed content
 * 2. Disconnected (5-30s): orange banner with countdown, manual retry
 * 3. Failed (> 30s): full-screen reconnect modal
 *
 * `window.__RUSTCHAT_E2E__` is installed by the live Vite build
 * (`VITE_E2E=true`) and drives the real WebSocket composable. Disconnecting
 * closes the real socket and only suppresses the automatic reconnect timer so
 * the elapsed-time transitions remain observable.
 */

const INITIAL_RECONNECT_BANNER = '[data-testid="connection-status-bar"]'
const CONNECTION_INDICATOR = '[data-testid="connection-indicator"]'
const MAIN_CONTENT = '[data-testid="main-content"]'

let liveState: LiveState

async function disconnect(page: Page): Promise<void> {
  await page.evaluate(() => window.__RUSTCHAT_E2E__!.disconnectWebSocket())
}

async function reconnect(page: Page): Promise<void> {
  await page.evaluate(() => window.__RUSTCHAT_E2E__!.reconnectWebSocket())
  await expect(page.locator(`${CONNECTION_INDICATOR}[data-status="connected"]`)).toBeVisible({
    timeout: 30000,
  })
}

test.describe('WebSocket Connection States against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await markAllLiveRead(liveState.admin)
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('shows reconnecting banner on brief disconnect', async ({ page }) => {
    await disconnect(page)

    const banner = page.locator(INITIAL_RECONNECT_BANNER)
    await expect(banner).toBeVisible()
    await expect(banner).toHaveAttribute('data-status', 'reconnecting')
    await expect(banner).toContainText('Reconnecting')

    const content = page.locator(MAIN_CONTENT)
    await expect(content).toHaveClass(/opacity-80/)

    const indicator = page.locator(CONNECTION_INDICATOR)
    await expect(indicator).toHaveClass(/bg-amber-500/)

    const sendButton = page.locator('[data-testid="send-button"]')
    await expect(sendButton).toBeDisabled()
    await expect(sendButton).toHaveAttribute('title', 'Reconnecting...')

    await reconnect(page)

    await expect(banner).not.toBeVisible()
    await expect(content).not.toHaveClass(/opacity-80/)
    await expect(indicator).toHaveClass(/bg-green-500/)
  })

  test('shows disconnected state with countdown', async ({ page }) => {
    await disconnect(page)
    await page.waitForTimeout(5500)

    const banner = page.locator(INITIAL_RECONNECT_BANNER)
    await expect(banner).toHaveAttribute('data-status', 'disconnected', { timeout: 10000 })
    await expect(banner).toContainText('Connection lost')
    await expect(banner).toContainText('Retrying in')

    await expect(page.locator('[data-testid="retry-connection-button"]')).toBeVisible()

    const content = page.locator(MAIN_CONTENT)
    await expect(content).toHaveClass(/opacity-60/)

    const indicator = page.locator(CONNECTION_INDICATOR)
    await expect(indicator).toHaveClass(/bg-orange-500/)
  })

  test('manual retry button restores the connection', async ({ page }) => {
    await disconnect(page)
    await expect(page.locator(INITIAL_RECONNECT_BANNER)).toHaveAttribute(
      'data-status',
      'disconnected',
      { timeout: 15000 }
    )

    await page.click('[data-testid="retry-connection-button"]')

    // The retry handler runs the real disconnect/connect path, so the banner
    // eventually clears and the indicator returns to green.
    await expect(page.locator(`${CONNECTION_INDICATOR}[data-status="connected"]`)).toBeVisible({
      timeout: 30000,
    })
    await expect(page.locator(INITIAL_RECONNECT_BANNER)).not.toBeVisible()
  })

  test('shows critical disconnection modal after timeout', async ({ page }) => {
    await disconnect(page)
    await page.waitForTimeout(30500)

    const modal = page.locator('[data-testid="connection-lost-modal"]')
    await expect(modal).toBeVisible()
    await expect(modal).toContainText('Disconnected')
    await expect(modal).toContainText('Your conversation may be out of date')

    // The real modal dims/blurs the app through its backdrop.
    await expect(page.locator('[data-testid="connection-lost-backdrop"]')).toHaveClass(
      /backdrop-blur/
    )

    await expect(page.locator('[data-testid="modal-reconnect-button"]')).toBeVisible()
    await expect(page.locator('[data-testid="modal-refresh-button"]')).toBeVisible()

    const indicator = page.locator(CONNECTION_INDICATOR)
    await expect(indicator).toHaveClass(/bg-red-500/)
  })

  test('reconnect button in modal restores connection', async ({ page }) => {
    await disconnect(page)
    await page.waitForTimeout(30500)

    await expect(page.locator('[data-testid="connection-lost-modal"]')).toBeVisible()
    await page.click('[data-testid="modal-reconnect-button"]')

    await expect(page.locator('[data-testid="connection-lost-modal"]')).not.toBeVisible({
      timeout: 15000,
    })
    await expect(page.locator(`${CONNECTION_INDICATOR}[data-status="connected"]`)).toBeVisible({
      timeout: 30000,
    })
    await expect(page.locator(CONNECTION_INDICATOR)).toHaveClass(/bg-green-500/)
  })

  test('refresh button in modal reloads the app', async ({ page }) => {
    await disconnect(page)
    await page.waitForTimeout(30500)

    await expect(page.locator('[data-testid="connection-lost-modal"]')).toBeVisible()

    const reloaded = page.waitForEvent('load')
    await page.click('[data-testid="modal-refresh-button"]')
    await reloaded

    // The session token is persisted, so the reloaded app authenticates and
    // reconnects instead of landing on a broken shell.
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await expect(page.locator(`${CONNECTION_INDICATOR}[data-status="connected"]`)).toBeVisible({
      timeout: 30000,
    })
  })

  test('composer is disabled during all disconnect states', async ({ page }) => {
    const input = page.locator('[data-testid="message-input"]')
    await input.fill('Test message')

    await disconnect(page)

    const sendButton = page.locator('[data-testid="send-button"]')
    await expect(sendButton).toBeDisabled()

    await page.waitForTimeout(5500)
    await expect(sendButton).toBeDisabled()

    await page.waitForTimeout(25000)
    await expect(sendButton).toBeDisabled()

    await reconnect(page)

    await expect(sendButton).toBeEnabled()
    await expect(input).toHaveValue('Test message')
  })

  test('tooltip shows correct disabled reason', async ({ page }) => {
    await disconnect(page)

    const sendButton = page.locator('[data-testid="send-button"]')
    await expect(sendButton).toHaveAttribute('title', 'Reconnecting...')
  })

  test('connection indicator updates through all states', async ({ page }) => {
    const indicator = page.locator(CONNECTION_INDICATOR)

    await expect(indicator).toHaveAttribute('data-status', 'connected')
    await expect(indicator).toHaveAttribute('aria-label', 'Connection: connected')
    await expect(indicator).toHaveClass(/bg-green-500/)

    await disconnect(page)
    await expect(indicator).toHaveAttribute('data-status', 'reconnecting')
    await expect(indicator).toHaveAttribute('aria-label', 'Connection: reconnecting')
    await expect(indicator).toHaveClass(/bg-amber-500/)

    await page.waitForTimeout(5500)
    await expect(indicator).toHaveAttribute('data-status', 'disconnected', { timeout: 10000 })
    await expect(indicator).toHaveAttribute('aria-label', 'Connection: disconnected')
    await expect(indicator).toHaveClass(/bg-orange-500/)

    await page.waitForTimeout(25000)
    await expect(indicator).toHaveAttribute('data-status', 'failed', { timeout: 10000 })
    await expect(indicator).toHaveAttribute('aria-label', 'Connection: failed')
    await expect(indicator).toHaveClass(/bg-red-500/)
  })
})

test.describe('Accessibility against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('status bar has correct ARIA attributes', async ({ page }) => {
    await disconnect(page)

    const banner = page.locator(INITIAL_RECONNECT_BANNER)
    await expect(banner).toBeVisible()
    await expect(banner).toHaveAttribute('role', 'status')
    await expect(banner).toHaveAttribute('aria-live', 'polite')
  })

  test('modal has correct ARIA attributes', async ({ page }) => {
    await disconnect(page)
    await page.waitForTimeout(30500)

    const modal = page.locator('[data-testid="connection-lost-modal"]')
    await expect(modal).toBeVisible()
    await expect(modal).toHaveAttribute('role', 'dialog')
    await expect(modal).toHaveAttribute('aria-modal', 'true')
  })

  test('status indicator has aria-label', async ({ page }) => {
    const indicator = page.locator(CONNECTION_INDICATOR)
    await expect(indicator).toHaveAttribute(
      'aria-label',
      /Connection: (connected|reconnecting|disconnected|failed)/
    )
  })
})

test.describe('WebSocket Reconnection Sync against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await markAllLiveRead(liveState.admin)
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('syncs missed messages after reconnect', async ({ page }) => {
    const channelId = await page.evaluate(() => window.__RUSTCHAT_E2E__!.getCurrentChannelId())
    expect(channelId).toBe(liveState.channels.general.id)

    await disconnect(page)
    await expect(page.locator(INITIAL_RECONNECT_BANNER)).toBeVisible()

    const message = uniqueMessage('missed while disconnected')
    const posted = await page.evaluate(
      async options => {
        return await window.__RUSTCHAT_E2E__!.sendMessageAsOtherUser(
          options.channelId,
          options.message,
          { token: options.token, apiBase: options.apiBase }
        )
      },
      {
        channelId: channelId!,
        message,
        token: liveState.secondUser.token,
        apiBase: liveState.apiBase,
      }
    )
    expect(posted.id).toBeTruthy()

    await reconnect(page)

    await expect(page.locator('.message-content', { hasText: message })).toBeVisible({
      timeout: 15000,
    })
  })

  test('browser network flap shows offline state and syncs missed messages on reconnect', async ({
    page,
    context,
  }) => {
    const channelId = liveState.channels.general.id
    const queuedMessage = uniqueMessage('queued during network flap')
    const missedMessage = uniqueMessage('missed during network flap')
    const banner = page.locator(INITIAL_RECONNECT_BANNER)
    const input = page.locator('[aria-label="Message composer"]')

    await context.setOffline(true)
    await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false)
    await expect(banner).toHaveAttribute('data-status', 'offline')
    await expect(banner).toContainText('You are offline')
    await expect(page.locator(CONNECTION_INDICATOR)).toHaveAttribute('data-status', 'offline')

    await input.fill(queuedMessage)
    await input.press('Enter')
    const queuedRow = page.locator('[data-message-id]', { hasText: queuedMessage })
    await expect(queuedRow).toHaveCount(1)
    await expect(queuedRow.getByTestId('message-status-queued')).toBeVisible()

    await sendLiveMessage(liveState.secondUser, channelId, missedMessage)
    await context.setOffline(false)

    await expect(page.locator(`${CONNECTION_INDICATOR}[data-status="connected"]`)).toBeVisible({
      timeout: 30000,
    })
    await expect(banner).not.toBeVisible({ timeout: 15000 })
    await expect(queuedRow).toHaveCount(1, { timeout: 15000 })
    await expect(queuedRow.getByTestId('message-status-queued')).toHaveCount(0, { timeout: 15000 })
    const missedMessageRow = page.locator('.message-content', { hasText: missedMessage })
    await expect(missedMessageRow).toHaveCount(1, { timeout: 15000 })
    await expect(missedMessageRow).toBeVisible()
    await expect
      .poll(() => livePostCount(liveState.admin, channelId, queuedMessage), { timeout: 15000 })
      .toBe(1)
    await expect(queuedRow).toHaveCount(1)
    await expect(missedMessageRow).toHaveCount(1)
  })

  test('delivers unread counts through the real unread store', async ({ page }) => {
    await page.evaluate(() => window.__RUSTCHAT_E2E__!.refreshUnreadCounts())
    const indicator = page.locator('[data-testid="unread-indicator"]')
    await expect(indicator).not.toBeVisible()

    await page.evaluate(channelId => {
      window.__RUSTCHAT_E2E__!.deliverUnreadCounts(channelId, 3)
    }, liveState.channels.random.id)

    await expect(indicator).toBeVisible()
  })
})
