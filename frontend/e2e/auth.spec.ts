import { expect, test } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  liveCredentials,
  loadLiveState,
  mintLiveToken,
  seedStoredToken,
} from './support/live'

test.describe('Authentication against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(() => {
    clearLiveRateLimits()
  })

  test('signs in through the real login endpoint', async ({ page }) => {
    const credentials = liveCredentials()

    await page.goto('/login')
    await page.fill('#email', credentials.admin.email)
    await page.fill('#password', credentials.admin.password)
    await page.click('button[type="submit"]')

    await expect(page).toHaveURL('/', { timeout: 30000 })
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken).toBeTruthy()
  })

  test('logs out when the JWT expires during an active session', async ({ page }) => {
    const shortLivedToken = mintLiveToken({ expiresInSeconds: 8 })

    await seedStoredToken(page, shortLivedToken)
    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })

    await expect(page).toHaveURL('/login', { timeout: 20000 })
    await expect(page.locator('#email')).toBeVisible()

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken ?? '').toBe('')
  })

  test('closes the websocket with an auth-expiry close when the JWT expires', async ({ page }) => {
    const state = loadLiveState()
    const shortLivedToken = mintLiveToken({ expiresInSeconds: 3 })

    await page.goto('/login')

    const closeEvent = await page.evaluate(
      async ({ url, token }) => {
        return await new Promise<{ code?: number; reason?: string; error?: string }>(resolve => {
          const socket = new WebSocket(url, [token])
          const timer = window.setTimeout(() => {
            try {
              socket.close()
            } catch {
              // ignore
            }
            resolve({ error: 'websocket close timed out' })
          }, 15000)

          socket.addEventListener('close', event => {
            window.clearTimeout(timer)
            resolve({ code: event.code, reason: event.reason })
          })
          socket.addEventListener('error', () => {
            // The close listener carries the authoritative result.
          })
        })
      },
      { url: `${state.wsBase}/api/v4/websocket`, token: shortLivedToken }
    )

    expect(closeEvent.error).toBeUndefined()
    expect(closeEvent.code).toBe(1008)
    expect(closeEvent.reason || '').toMatch(/expired/i)
  })

  test('logs out on token expiry and does not reconnect the websocket', async ({ page }) => {
    const shortLivedToken = mintLiveToken({ expiresInSeconds: 10 })

    // Counters live in sessionStorage because the expiry logout performs a
    // full-page navigation to /login; an in-memory counter would be reset
    // before we can read it.
    await page.addInitScript(() => {
      if (sessionStorage.getItem('__e2e_ws_hooked') === '1') {
        return
      }
      sessionStorage.setItem('__e2e_ws_hooked', '1')

      const bump = (key: string) => {
        const current = Number(sessionStorage.getItem(key) || '0')
        sessionStorage.setItem(key, String(current + 1))
      }

      const NativeWebSocket = window.WebSocket
      class RecordingWebSocket extends NativeWebSocket {
        constructor(url: string | URL, protocols?: string | string[]) {
          super(url, protocols)
          bump('__e2e_ws_created')
          this.addEventListener('close', event => {
            bump('__e2e_ws_closed')
            sessionStorage.setItem('__e2e_ws_last_close', String(event.code))
          })
        }
      }

      ;(window as unknown as { WebSocket: typeof WebSocket }).WebSocket =
        RecordingWebSocket as unknown as typeof WebSocket
    })
    await seedStoredToken(page, shortLivedToken)

    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })

    await expect(page).toHaveURL('/login', { timeout: 25000 })

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken ?? '').toBe('')

    const wsCount = (key: string) =>
      page.evaluate(k => Number(sessionStorage.getItem(k) || '0'), key)

    expect(await wsCount('__e2e_ws_created')).toBeGreaterThan(0)
    expect(await wsCount('__e2e_ws_closed')).toBeGreaterThan(0)

    const createdAfterLogout = await wsCount('__e2e_ws_created')
    await page.waitForTimeout(3000)
    expect(await wsCount('__e2e_ws_created')).toBe(createdAfterLogout)
  })
})
