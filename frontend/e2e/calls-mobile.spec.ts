import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  seedStoredToken,
  selectLiveChannel,
  waitForLiveHelpers,
  type LiveChannel,
  type LiveState,
} from './support/live'

const MOBILE_VIEWPORT = { width: 390, height: 844 }

test.use({
  launchOptions: {
    args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'],
  },
})
test.skip(({ browserName }) => browserName !== 'chromium', 'fake media flags are Chromium-only')

function activeCall(page: Page) {
  return page.locator('[data-testid="active-call"]')
}

interface CallSignal {
  channel: string
  type: string
  payload: Record<string, unknown>
}

function callSignals(frames: string[]): CallSignal[] {
  const signals: CallSignal[] = []
  for (const frame of frames) {
    try {
      const parsed = JSON.parse(frame) as {
        event?: string
        channel_id?: string
        data?: {
          channel_id?: string
          channel_id_raw?: string
          signal?: Record<string, unknown>
        }
      }
      if (parsed.event !== 'custom_com.mattermost.calls_signal') continue
      const data = parsed.data ?? {}
      const channel = data.channel_id_raw || data.channel_id || parsed.channel_id
      const signal = data.signal
      if (channel && typeof signal?.type === 'string') {
        signals.push({ channel, type: signal.type, payload: signal })
      }
    } catch {
      // Ignore non-JSON frames.
    }
  }
  return signals
}

async function captureWebSocketFrames(page: Page, frames: string[]): Promise<void> {
  page.on('websocket', socket => {
    socket.on('framereceived', event => {
      frames.push(
        typeof event.payload === 'string' ? event.payload : event.payload.toString('utf8')
      )
    })
  })
}

async function openMobileContext(
  browser: Browser,
  token: string,
  frames: string[],
  contexts: BrowserContext[]
) {
  const context = await browser.newContext({
    viewport: MOBILE_VIEWPORT,
    permissions: ['microphone'],
  })
  contexts.push(context)
  const page = await context.newPage()
  await captureWebSocketFrames(page, frames)
  await seedStoredToken(page, token)
  await page.goto('/')
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
  await waitForLiveHelpers(page)
  await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
  return { context, page }
}

async function selectMobileChannel(page: Page, channel: LiveChannel): Promise<void> {
  const channelItem = page.locator(`[data-channel-id="${channel.id}"]`)
  if (!(await channelItem.isVisible())) {
    await page.getByRole('button', { name: 'Toggle navigation menu' }).click()
    await expect(channelItem).toBeVisible({ timeout: 15000 })
  }
  await selectLiveChannel(page, channel)
}

async function callActionViaApi(
  state: LiveState,
  token: string,
  channelId: string,
  action: 'leave' | 'end'
): Promise<void> {
  const v4Base = state.apiBase.replace(/\/api\/v1\/?$/, '/api/v4')
  try {
    const response = await fetch(
      `${v4Base}/plugins/com.mattermost.calls/calls/${channelId}/${action}`,
      {
        method: 'POST',
        headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
      }
    )
    if (!response.ok) {
      console.warn(`Calls cleanup ${action} failed with HTTP ${response.status}`)
    }
  } catch (error) {
    console.warn(`Calls cleanup ${action} request failed`, error)
  }
}

async function clearActiveCallForChannel(state: LiveState, channelId: string): Promise<void> {
  await callActionViaApi(state, state.admin.token, channelId, 'end')
  await callActionViaApi(state, state.admin.token, channelId, 'leave')
  await callActionViaApi(state, state.secondUser.token, channelId, 'leave')
}

let liveState: LiveState

test.describe('Mobile light calls against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(() => {
    clearLiveRateLimits()
    liveState = loadLiveState()
  })

  test('joins, mutes, receives calls_signal, and leaves from two mobile clients', async ({
    browser,
  }) => {
    const adminFrames: string[] = []
    const secondFrames: string[] = []
    const contexts: BrowserContext[] = []
    const channelId = liveState.channels.general.id

    // Redis persists call state across backend restarts; clear any stale call
    // so the channel renders Start audio call instead of Join active call.
    await clearActiveCallForChannel(liveState, channelId)

    try {
      const admin = await openMobileContext(browser, liveState.admin.token, adminFrames, contexts)
      const second = await openMobileContext(
        browser,
        liveState.secondUser.token,
        secondFrames,
        contexts
      )
      await selectMobileChannel(admin.page, liveState.channels.general)
      await selectMobileChannel(second.page, liveState.channels.general)

      const channelHeader = admin.page.locator('header').filter({
        has: admin.page.getByRole('heading', {
          name: liveState.channels.general.display_name || liveState.channels.general.name,
        }),
      })
      await channelHeader.getByRole('button', { name: 'Start audio call' }).click()
      await expect(activeCall(admin.page)).toHaveCount(1, { timeout: 30000 })
      await expect(activeCall(admin.page)).toBeVisible()
      await expect(admin.page.locator('[data-testid="call-failure"]')).toHaveCount(0)
      await expect(
        activeCall(admin.page).getByRole('button', { name: 'Share screen' })
      ).toHaveCount(0)
      await expect(admin.page.locator('video')).toHaveCount(0)

      // The incoming alertdialog is the canonical accept path and overlays the
      // ChannelHeader Join button on mobile.
      const incomingCallDialog = second.page.getByRole('alertdialog', { name: 'Incoming Call' })
      await expect(incomingCallDialog).toBeVisible({ timeout: 30000 })
      const acceptButton = incomingCallDialog.getByRole('button', { name: 'Accept call' })
      await expect(acceptButton).toBeVisible()
      await acceptButton.click()
      await expect(activeCall(second.page)).toHaveCount(1, { timeout: 30000 })
      await expect(activeCall(second.page)).toBeVisible()
      await expect(second.page.locator('[data-testid="call-failure"]')).toHaveCount(0)
      await expect(
        activeCall(second.page).getByRole('button', { name: 'Share screen' })
      ).toHaveCount(0)

      await expect
        .poll(
          () =>
            callSignals([...adminFrames, ...secondFrames]).some(signal => {
              if (signal.channel !== liveState.channels.general.id) return false
              if (signal.type === 'answer') {
                return typeof signal.payload.sdp === 'string' && signal.payload.sdp.length > 0
              }
              return (
                signal.type === 'ice-candidate' &&
                typeof signal.payload.candidate === 'string' &&
                signal.payload.candidate.length > 0
              )
            }),
          { timeout: 30000 }
        )
        .toBe(true)

      const unmute = activeCall(second.page).getByRole('button', { name: 'Unmute' })
      await expect(unmute).toBeVisible({ timeout: 15000 })
      await unmute.click()
      await expect(activeCall(second.page).getByRole('button', { name: 'Mute' })).toBeVisible({
        timeout: 15000,
      })

      await expect(activeCall(admin.page)).toContainText(/2 participants/, { timeout: 30000 })

      await activeCall(second.page).getByRole('button', { name: 'Leave call' }).click()
      await expect(second.page.locator('[data-testid="active-call"]')).toHaveCount(0, {
        timeout: 30000,
      })
      await expect(activeCall(admin.page)).toContainText(/1 participant/, { timeout: 30000 })

      await activeCall(admin.page).getByRole('button', { name: 'Leave call' }).click()
      await expect(admin.page.locator('[data-testid="active-call"]')).toHaveCount(0, {
        timeout: 30000,
      })
    } finally {
      await clearActiveCallForChannel(liveState, channelId)
      await Promise.allSettled(contexts.map(context => context.close()))
    }
  })
})
