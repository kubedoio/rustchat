import { expect, test, type Browser, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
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

function callSignalTypes(frames: string[], channelId: string): string[] {
  const types: string[] = []
  for (const frame of frames) {
    try {
      const parsed = JSON.parse(frame) as {
        event?: string
        channel_id?: string
        data?: { channel_id?: string; channel_id_raw?: string; signal?: { type?: string } }
      }
      if (parsed.event !== 'custom_com.mattermost.calls_signal') continue
      const data = parsed.data ?? {}
      const channel = data.channel_id_raw || data.channel_id || parsed.channel_id
      const type = data.signal?.type
      if (channel === channelId && type) types.push(type)
    } catch {
      // Ignore non-JSON frames.
    }
  }
  return types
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

async function openMobileContext(browser: Browser, token: string, frames: string[]) {
  const context = await browser.newContext({
    viewport: MOBILE_VIEWPORT,
    permissions: ['microphone'],
  })
  const page = await context.newPage()
  await captureWebSocketFrames(page, frames)
  await openLiveApp(page, token)
  return { context, page }
}

async function callActionViaApi(
  token: string,
  channelId: string,
  action: 'leave' | 'end'
): Promise<void> {
  try {
    const state = loadLiveState()
    const v4Base = state.apiBase.replace(/\/api\/v1\/?$/, '/api/v4')
    await fetch(`${v4Base}/plugins/com.mattermost.calls/calls/${channelId}/${action}`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    })
  } catch {
    // Best-effort cleanup for failed runs; the UI assertions cover the main flow.
  }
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
    const admin = await openMobileContext(browser, liveState.admin.token, adminFrames)
    const second = await openMobileContext(browser, liveState.secondUser.token, secondFrames)

    try {
      await selectLiveChannel(admin.page, liveState.channels.general)
      await selectLiveChannel(second.page, liveState.channels.general)

      await admin.page.getByRole('button', { name: 'Start audio call' }).click()
      await expect(activeCall(admin.page)).toHaveCount(1, { timeout: 30000 })
      await expect(activeCall(admin.page)).toBeVisible()
      await expect(admin.page.locator('[data-testid="call-failure"]')).toHaveCount(0)
      await expect(
        activeCall(admin.page).getByRole('button', { name: 'Share screen' })
      ).toHaveCount(0)
      await expect(admin.page.locator('video')).toHaveCount(0)

      const joinButton = second.page.getByRole('button', { name: 'Join active call' })
      await expect(joinButton).toBeVisible({ timeout: 30000 })
      await joinButton.click()
      await expect(activeCall(second.page)).toHaveCount(1, { timeout: 30000 })
      await expect(activeCall(second.page)).toBeVisible()
      await expect(second.page.locator('[data-testid="call-failure"]')).toHaveCount(0)
      await expect(
        activeCall(second.page).getByRole('button', { name: 'Share screen' })
      ).toHaveCount(0)

      await expect
        .poll(
          () =>
            callSignalTypes([...adminFrames, ...secondFrames], liveState.channels.general.id).some(
              type => ['ice-candidate', 'answer', 'connection-state'].includes(type)
            ),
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
      const channelId = liveState.channels.general.id
      await callActionViaApi(liveState.admin.token, channelId, 'end')
      await Promise.allSettled([
        callActionViaApi(liveState.admin.token, channelId, 'leave'),
        callActionViaApi(liveState.secondUser.token, channelId, 'leave'),
      ])
      await admin.context.close()
      await second.context.close()
    }
  })
})
