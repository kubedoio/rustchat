import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  isPostResponseFor,
  liveApi,
  livePostCount,
  loadLiveState,
  markAllLiveRead,
  seedStoredToken,
  selectLiveChannel,
  sendLiveMessage,
  tapLiveWebSocket,
  uniqueMessage,
  waitForLiveHelpers,
  type LiveChannel,
  type LiveState,
} from './support/live'

test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

const STATUS_BAR = '[data-testid="connection-status-bar"]'
const CONNECTION_INDICATOR = '[data-testid="connection-indicator"]'
const CONNECTED = `${CONNECTION_INDICATOR}[data-status="connected"]`
const COMPOSER = '[aria-label="Message composer"]'
const CHROMIUM_ONLY = 'mobile emulation requires Chromium'
const T15 = { timeout: 15000 }
const T30 = { timeout: 30000 }
type LiveFrame = { event?: string; action?: string; data?: { connection_id?: string } }

const msgRow = (page: Page, text: string) => page.locator('[data-message-id]', { hasText: text })
const msgText = (page: Page, text: string) => page.locator('.message-content', { hasText: text })
const parsedFrames = (f: string[]): LiveFrame[] => f.map(x => JSON.parse(x) as LiveFrame)

async function expectServerCount(state: LiveState, channelId: string, message: string) {
  await expect.poll(() => livePostCount(state.admin, channelId, message), T15).toBe(1)
}

const waitConnected = (page: Page) => expect(page.locator(CONNECTED)).toBeVisible(T30)

async function waitForPosts(page: Page, channelId: string, match?: (url: URL) => boolean) {
  const response = await page.waitForResponse(r => {
    if (r.request().method() !== 'GET') return false
    const url = new URL(r.url())
    return url.pathname === `/api/v1/channels/${channelId}/posts` && (!match || match(url))
  }, T15)
  expect(response.ok(), `GET posts failed with HTTP ${response.status()}`).toBe(true)
}

async function openMobileChannel(page: Page, state: LiveState, channel: LiveChannel) {
  await seedStoredToken(page, state.admin.token)
  await page.goto('/')
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible(T30)
  await waitForLiveHelpers(page)
  await waitConnected(page)
  const channelItem = page.locator(`[data-channel-id="${channel.id}"]`)
  if (!(await channelItem.isVisible()))
    await page.getByRole('button', { name: 'Toggle navigation menu' }).click()
  await expect(channelItem).toBeVisible(T15)
  await selectLiveChannel(page, channel)
  await expect(page.locator(COMPOSER)).toBeVisible(T15)
}

test.describe('Mobile reconnect and network-flap resilience against the live backend', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', CHROMIUM_ONLY)
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(() => clearLiveRateLimits())

  test('mobile network flap queues sends and syncs missed messages', async ({ page, context }) => {
    const state = loadLiveState()
    await markAllLiveRead(state.admin)
    const channel = state.channels.general
    await openMobileChannel(page, state, channel)
    const input = page.locator(COMPOSER)
    const queuedMessage = uniqueMessage('mobile queued')
    const missedMessage = uniqueMessage('mobile missed')
    const banner = page.locator(STATUS_BAR)
    await context.setOffline(true)
    await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false)
    await expect(banner).toHaveAttribute('data-status', 'offline')
    await expect(banner).toContainText('You are offline')
    await expect(page.locator(CONNECTION_INDICATOR)).toHaveAttribute('data-status', 'offline')
    await input.fill(queuedMessage)
    await input.press('Enter')
    const queuedRow = msgRow(page, queuedMessage)
    await expect(queuedRow.getByTestId('message-status-queued')).toBeVisible()
    await expect(queuedRow).toHaveCount(1)
    await sendLiveMessage(state.secondUser, channel.id, missedMessage)
    await context.setOffline(false)
    await waitConnected(page)
    await expect(banner).not.toBeVisible(T15)
    await expect(queuedRow.getByTestId('message-status-queued')).toHaveCount(0, T15)
    await expect(msgText(page, missedMessage)).toBeVisible(T15)
    await expectServerCount(state, channel.id, queuedMessage)
    await expect(queuedRow).toHaveCount(1)
  })

  test('failed sends retry once and optimistic sends stay deduplicated', async ({ page }) => {
    const state = loadLiveState()
    const channel = state.channels.general
    const tap = await tapLiveWebSocket(page)
    const postPattern = `**/channels/${channel.id}/posts`
    let firstClientId = ''
    try {
      await openMobileChannel(page, state, channel)
      const input = page.locator(COMPOSER)
      const failedMessage = uniqueMessage('mobile failed')
      await page.route(postPattern, async route => {
        if (route.request().method() !== 'POST') return route.continue()
        const body = route.request().postDataJSON() as { client_msg_id?: string } | null
        firstClientId = body?.client_msg_id ?? ''
        const committed = await route.fetch()
        expect(committed.ok(), `first POST failed with HTTP ${committed.status()}`).toBe(true)
        await route.fulfill({ status: 503, contentType: 'application/json', body: '{}' })
      })
      tap.setDropMessage(failedMessage)
      await input.fill(failedMessage)
      await input.press('Enter')
      const failedRow = msgRow(page, failedMessage)
      await expect(failedRow.getByTestId('message-status-failed')).toBeVisible(T15)
      await expect(failedRow.getByTestId('message-retry-button')).toBeVisible()
      await expect.poll(tap.dropped, T15).toBe(true)
      await expectServerCount(state, channel.id, failedMessage)
      const retry = page.waitForResponse(r => isPostResponseFor(r, failedMessage))
      tap.setDropMessage(null)
      await page.unroute(postPattern)
      await failedRow.getByTestId('message-retry-button').click()
      const retryResponse = await retry
      expect(retryResponse.ok(), `retry POST failed with HTTP ${retryResponse.status()}`).toBe(true)
      const retryBody = retryResponse.request().postDataJSON() as { client_msg_id?: string } | null
      await expect(failedRow.getByTestId('message-status-failed')).toHaveCount(0, T15)
      await expect(page.getByText('Sending...', { exact: true })).toHaveCount(0, T15)
      await expect(failedRow).toHaveCount(1)
      await expectServerCount(state, channel.id, failedMessage)
      expect(firstClientId).toBeTruthy()
      expect(retryBody?.client_msg_id).toBe(firstClientId)
      const echoedMessage = uniqueMessage('mobile echo')
      const created = page.waitForResponse(r => isPostResponseFor(r, echoedMessage), T15)
      await input.fill(echoedMessage)
      await input.press('Enter')
      expect((await created).ok()).toBe(true)
      const hasEcho = (text: string) =>
        tap.serverFrames.some(f => f.includes('"event":"posted"') && f.includes(text))
      await expect.poll(() => hasEcho(echoedMessage), T15).toBe(true)
      const echoedRow = msgRow(page, echoedMessage)
      await expect(echoedRow).toHaveCount(1, T15)
      await expect(page.getByText('Sending...', { exact: true })).toHaveCount(0, T15)
      await expectServerCount(state, channel.id, echoedMessage)
      await expect(echoedRow).toBeVisible()
    } finally {
      tap.setDropMessage(null)
    }
  })

  test('scroll-back paging loads older messages without duplicates', async ({ page }) => {
    const state = loadLiveState()
    const suffix = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
    const channel = await liveApi<LiveChannel>(state.admin, '/channels', {
      method: 'POST',
      body: {
        team_id: state.team.id,
        name: `e2e-scroll-${suffix}`,
        display_name: `Scroll ${suffix}`,
        channel_type: 'public',
      },
    })
    try {
      const runId = uniqueMessage('scroll')
      const label = (index: number) => `${runId} #${String(index).padStart(3, '0')}`
      for (let i = 0; i < 55; i += 1) await sendLiveMessage(state.admin, channel.id, label(i))
      const oldest = label(0)
      const newest = label(54)
      await openMobileChannel(page, state, channel)
      await expect(msgText(page, newest)).toBeVisible(T15)
      await expect(msgText(page, oldest)).toHaveCount(0)
      const scroller = page
        .locator('.custom-scrollbar.overflow-y-auto:has([data-message-id])')
        .first()
      const scrollToTop = () =>
        scroller.evaluate(element => {
          element.scrollTop = 0
          element.dispatchEvent(new Event('scroll'))
        })
      const olderPage = waitForPosts(page, channel.id, url => url.searchParams.has('before'))
      await scrollToTop()
      await olderPage
      await expect(msgText(page, oldest)).toHaveCount(1, T15)
      await expect(msgText(page, newest)).toHaveCount(1)
      await scrollToTop()
      await expect(msgText(page, oldest)).toBeVisible()
    } finally {
      await liveApi(state.admin, `/channels/${channel.id}`, { method: 'DELETE' }).catch(() => {})
    }
  })

  test('visibility refresh shows missed message once', async ({ page }) => {
    const state = loadLiveState()
    const channel = state.channels.general
    await markAllLiveRead(state.admin)
    const missedMessage = uniqueMessage('visibility missed')
    const tap = await tapLiveWebSocket(page)
    const setVisibility = (value: 'hidden' | 'visible') =>
      page.evaluate(value => {
        Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => value })
        document.dispatchEvent(new Event('visibilitychange'))
      }, value)
    try {
      await openMobileChannel(page, state, channel)
      await setVisibility('hidden')
      await expect.poll(() => page.evaluate(() => document.visibilityState)).toBe('hidden')
      tap.setDropMessage(missedMessage)
      await sendLiveMessage(state.secondUser, channel.id, missedMessage)
      await expect.poll(tap.dropped, T15).toBe(true)
      await expect(msgText(page, missedMessage)).toHaveCount(0)
      await expectServerCount(state, channel.id, missedMessage)
      tap.setDropMessage(null)
      const refreshed = waitForPosts(page, channel.id)
      await setVisibility('visible')
      await refreshed
      await expect(msgText(page, missedMessage)).toHaveCount(1, T15)
      await expect(msgText(page, missedMessage)).toBeVisible()
      await expectServerCount(state, channel.id, missedMessage)
    } finally {
      tap.setDropMessage(null)
    }
  })

  test('resync_required refreshes the current channel snapshot', async ({ page }) => {
    const state = loadLiveState()
    const channel = state.channels.general
    await markAllLiveRead(state.admin)
    const tap = await tapLiveWebSocket(page)
    await page.addInitScript(() => {
      const Native = window.WebSocket
      Object.defineProperty(window, 'WebSocket', {
        configurable: true,
        writable: true,
        value: new Proxy(Native, {
          construct(target, args: unknown[]) {
            const next = [...args]
            const url = new URL(String(next[0]), window.location.href)
            if (url.searchParams.has('connection_id')) {
              url.searchParams.set('sequence_number', '999999999')
              next[0] = url.toString()
            }
            const socket = Reflect.construct(target, next) as WebSocket
            socket.addEventListener('message', event => {
              if (!String(event.data).includes('"event":"hello"')) return
              queueMicrotask(() => {
                const scope = window as unknown as { helloSeen?: number }
                scope.helloSeen = (scope.helloSeen ?? 0) + 1
              })
            })
            return socket
          },
        }),
      })
    })
    const helloSeen = () =>
      page.evaluate(() => (window as unknown as { helloSeen?: number }).helloSeen ?? 0)
    const serverEvents = () => parsedFrames(tap.serverFrames)
    const preHello = () =>
      serverEvents()
        .filter(e => e.event === 'hello' || e.event === 'resync_required')
        .map(e => e.event)
        .join(',')
    const reconnectCount = () =>
      parsedFrames(tap.clientFrames).filter(e => e.action === 'reconnect').length
    try {
      await openMobileChannel(page, state, channel)
      await expect.poll(helloSeen, T15).toBeGreaterThan(0)
      await page.evaluate(() => window.__RUSTCHAT_E2E__!.disconnectWebSocket())
      await expect(page.locator(CONNECTION_INDICATOR)).toHaveAttribute(
        'data-status',
        'reconnecting'
      )
      const missedMessage = uniqueMessage('mobile resync')
      await sendLiveMessage(state.secondUser, channel.id, missedMessage)
      await expect(msgText(page, missedMessage)).toHaveCount(0)
      const refreshed = waitForPosts(page, channel.id)
      await page.evaluate(() => window.__RUSTCHAT_E2E__!.reconnectWebSocket())
      const resumeUrl = () => tap.urls.find(url => url.includes('connection_id')) ?? ''
      await expect.poll(resumeUrl, T15).toContain('sequence_number=999999999')
      const resumeParams = new URL(resumeUrl()).searchParams
      expect(resumeParams.has('connection_id')).toBe(true)
      expect(resumeParams.get('sequence_number')).toBe('999999999')
      await refreshed
      await waitConnected(page)
      await expect.poll(helloSeen, T15).toBeGreaterThan(1)
      await expect.poll(preHello, T15).toBe('hello,resync_required,hello')
      await expect(msgText(page, missedMessage)).toHaveCount(1, T15)
      await expect(msgText(page, missedMessage)).toBeVisible()
      await expectServerCount(state, channel.id, missedMessage)
      const postHelloMessage = uniqueMessage('post-hello resync')
      tap.setDropMessage(postHelloMessage)
      await sendLiveMessage(state.secondUser, channel.id, postHelloMessage)
      await expect.poll(tap.dropped, T15).toBe(true)
      await expect(msgText(page, postHelloMessage)).toHaveCount(0)
      tap.setDropMessage(null)
      const helloConnectionId = serverEvents()
        .filter(e => e.event === 'hello')
        .at(-1)?.data?.connection_id
      expect(helloConnectionId).toBeTruthy()
      const actionsBefore = reconnectCount()
      const postHelloRefresh = waitForPosts(page, channel.id)
      tap.sendToPage(
        JSON.stringify({
          event: 'resync_required',
          data: { reason: 'hub_lagged', connection_id: helloConnectionId, last_seq: 0 },
        })
      )
      await postHelloRefresh
      await expect.poll(reconnectCount, T15).toBeGreaterThan(actionsBefore)
      await expect(msgText(page, postHelloMessage)).toHaveCount(1, T15)
      await expect(msgText(page, postHelloMessage)).toBeVisible()
      await expectServerCount(state, channel.id, postHelloMessage)
    } finally {
      tap.setDropMessage(null)
    }
  })
})
