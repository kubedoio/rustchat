import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  liveCredentials,
  loadLiveState,
  mintLiveToken,
  seedStoredToken,
  waitForLiveHelpers,
  type LiveState,
} from './support/live'

interface TokenLeakTracker {
  consoleMessages: string[]
  pageErrors: string[]
  requestUrls: string[]
}

function trackTokenLeaks(page: Page): TokenLeakTracker {
  const tracker: TokenLeakTracker = {
    consoleMessages: [],
    pageErrors: [],
    requestUrls: [],
  }
  page.on('console', message => tracker.consoleMessages.push(message.text()))
  page.on('pageerror', error => tracker.pageErrors.push(error.message))
  page.on('request', request => tracker.requestUrls.push(request.url()))
  return tracker
}

function expectNoTokenLeak(page: Page, token: string, tracker: TokenLeakTracker): void {
  const encoded = encodeURIComponent(token)
  const logText = [...tracker.consoleMessages, ...tracker.pageErrors].join('\n')
  const requestUrls = tracker.requestUrls.join('\n')
  expect(logText).not.toContain(token)
  expect(page.url()).not.toContain(token)
  expect(requestUrls).not.toContain(token)
  expect(requestUrls).not.toContain(encoded)
}

async function expectNoHorizontalScroll(page: Page): Promise<void> {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth
  )
  expect(overflow).toBeLessThanOrEqual(1)
}

async function loginViaApi(
  state: LiveState,
  email: string,
  password: string
): Promise<{ token: string; user: { id: string } }> {
  const response = await fetch(`${state.apiBase}/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ email, password }),
  })
  if (!response.ok) {
    throw new Error(`live API login failed: HTTP ${response.status()} ${await response.text()}`)
  }
  return (await response.json()) as { token: string; user: { id: string } }
}

function v4Base(state: LiveState): string {
  return state.apiBase.replace(/\/api\/v1\/?$/, '/api/v4')
}

async function listActiveSessionIds(state: LiveState, token: string): Promise<string[]> {
  const response = await fetch(`${v4Base(state)}/users/me/sessions`, {
    headers: { Authorization: `Bearer ${token}` },
  })
  if (!response.ok) {
    throw new Error(
      `live API session list failed: HTTP ${response.status()} ${await response.text()}`
    )
  }
  const sessions = (await response.json()) as Array<{ id: string }>
  return sessions.map(session => session.id)
}

async function addUserToLiveWorkspace(state: LiveState, userId: string): Promise<void> {
  const headers = {
    Authorization: `Bearer ${state.admin.token}`,
    'Content-Type': 'application/json',
  }

  const teamMembersResponse = await fetch(`${state.apiBase}/teams/${state.team.id}/members`, {
    headers: { Authorization: `Bearer ${state.admin.token}` },
  })
  if (!teamMembersResponse.ok) {
    throw new Error(
      `live API team members failed: HTTP ${teamMembersResponse.status()} ${await teamMembersResponse.text()}`
    )
  }
  const teamMembers = (await teamMembersResponse.json()) as Array<{ user_id: string }>
  if (!teamMembers.some(member => member.user_id === userId)) {
    const addTeamMember = await fetch(`${state.apiBase}/teams/${state.team.id}/members`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ user_id: userId, role: 'member' }),
    })
    if (!addTeamMember.ok && addTeamMember.status !== 409) {
      throw new Error(
        `live API add team member failed: HTTP ${addTeamMember.status()} ${await addTeamMember.text()}`
      )
    }
  }

  const channelId = state.channels.general.id
  const channelMembersResponse = await fetch(`${state.apiBase}/channels/${channelId}/members`, {
    headers: { Authorization: `Bearer ${state.admin.token}` },
  })
  if (!channelMembersResponse.ok) {
    throw new Error(
      `live API channel members failed: HTTP ${channelMembersResponse.status()} ${await channelMembersResponse.text()}`
    )
  }
  const channelMembers = (await channelMembersResponse.json()) as Array<{ user_id: string }>
  if (!channelMembers.some(member => member.user_id === userId)) {
    const addChannelMember = await fetch(`${state.apiBase}/channels/${channelId}/members`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ user_id: userId }),
    })
    if (!addChannelMember.ok && addChannelMember.status !== 409) {
      throw new Error(
        `live API add channel member failed: HTTP ${addChannelMember.status()} ${await addChannelMember.text()}`
      )
    }
  }
}

async function ensureMobileLogoutAllUser(state: LiveState): Promise<{
  email: string
  password: string
  token: string
}> {
  const credentials = {
    username: 'e2emobile',
    email: 'e2e-mobile@example.test',
    password: liveCredentials().secondUser.password,
    display_name: 'Mobile Session',
  }
  const register = await fetch(`${state.apiBase}/auth/register`, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${state.admin.token}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(credentials),
  })
  if (!register.ok && register.status !== 409) {
    throw new Error(`live API register failed: HTTP ${register.status()} ${await register.text()}`)
  }

  const login = await loginViaApi(state, credentials.email, credentials.password)
  await addUserToLiveWorkspace(state, login.user.id)
  return {
    email: credentials.email,
    password: credentials.password,
    token: login.token,
  }
}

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
        }
      }

      ;(window as unknown as { WebSocket: typeof WebSocket }).WebSocket =
        RecordingWebSocket as unknown as typeof WebSocket
    })
    await seedStoredToken(page, shortLivedToken)

    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 15000 })

    await expect(page).toHaveURL('/login', { timeout: 25000 })

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken ?? '').toBe('')

    const wsCount = (key: string) =>
      page.evaluate(k => Number(sessionStorage.getItem(k) || '0'), key)

    expect(await wsCount('__e2e_ws_created')).toBeGreaterThan(0)

    // Expired logout skips /auth/logout and navigates immediately, so the page
    // can unload before the browser dispatches the socket close event. Server
    // close code 1008 is covered by the test above; here we assert the socket
    // was created and that logout never triggers a reconnect.
    const createdAfterLogout = await wsCount('__e2e_ws_created')
    await page.waitForTimeout(3000)
    expect(await wsCount('__e2e_ws_created')).toBe(createdAfterLogout)
  })
})

test.describe('Mobile auth and session journeys against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')
  test.use({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  })

  test.beforeEach(() => {
    clearLiveRateLimits()
  })

  test('signs in and logs out on a mobile viewport without leaking the token', async ({ page }) => {
    const credentials = liveCredentials()
    const leaks = trackTokenLeaks(page)

    await page.goto('/login')
    await expectNoHorizontalScroll(page)
    await page.fill('#email', credentials.admin.email)
    await page.fill('#password', credentials.admin.password)
    await page.click('button[type="submit"]')

    await expect(page).toHaveURL('/', { timeout: 30000 })
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await expectNoHorizontalScroll(page)

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken).toBeTruthy()
    expectNoTokenLeak(page, storedToken!, leaks)

    await page.getByTestId('user-menu-trigger').click()
    await page.getByRole('button', { name: 'Log out', exact: true }).click()

    await expect(page).toHaveURL('/login', { timeout: 15000 })
    await expect(page.locator('#email')).toBeVisible()
    await expect(page.getByTestId('session-notice')).toHaveCount(0)
    expect(await page.evaluate(() => sessionStorage.getItem('auth_token') ?? '')).toBe('')
    expectNoTokenLeak(page, storedToken!, leaks)
  })

  test('shows an expired-session notice after the token expires on mobile', async ({ page }) => {
    const shortLivedToken = mintLiveToken({ expiresInSeconds: 8 })
    const leaks = trackTokenLeaks(page)

    await seedStoredToken(page, shortLivedToken)
    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })

    await expect(page).toHaveURL('/login', { timeout: 20000 })
    const notice = page.getByTestId('session-notice')
    await expect(notice).toContainText('Session expired')
    await expect(page.getByRole('alertdialog')).toContainText('Session expired')
    await expectNoHorizontalScroll(page)
    expect(await page.evaluate(() => sessionStorage.getItem('auth_token') ?? '')).toBe('')
    expectNoTokenLeak(page, shortLivedToken, leaks)
  })

  test('shows a revoked-session notice when the active session is revoked on mobile', async ({
    page,
  }) => {
    const state = loadLiveState()
    const credentials = liveCredentials()
    const leaks = trackTokenLeaks(page)

    const sessionsBefore = await listActiveSessionIds(state, state.admin.token)
    const freshLogin = await loginViaApi(state, credentials.admin.email, credentials.admin.password)
    const sessionsAfter = await listActiveSessionIds(state, state.admin.token)
    const newSessionId = sessionsAfter.find(id => !sessionsBefore.includes(id))
    expect(newSessionId).toBeTruthy()

    await seedStoredToken(page, freshLogin.token)
    await page.goto('/')
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await waitForLiveHelpers(page)
    await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
    expectNoTokenLeak(page, freshLogin.token, leaks)

    const revoke = await fetch(`${v4Base(state)}/users/me/sessions/revoke`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${state.admin.token}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({ session_id: newSessionId }),
    })
    if (!revoke.ok) {
      throw new Error(
        `live API session revoke failed: HTTP ${revoke.status()} ${await revoke.text()}`
      )
    }

    await expect(page).toHaveURL('/login', { timeout: 20000 })
    await expect(page.getByTestId('session-notice')).toContainText('Session revoked')
    await expect(page.getByRole('alertdialog')).toContainText('Session revoked')
    await expectNoHorizontalScroll(page)
    expect(await page.evaluate(() => sessionStorage.getItem('auth_token') ?? '')).toBe('')
    expectNoTokenLeak(page, freshLogin.token, leaks)
  })

  test('logs out of all devices from mobile settings without leaking the token', async ({
    page,
  }) => {
    const state = loadLiveState()
    const mobileUser = await ensureMobileLogoutAllUser(state)
    const leaks = trackTokenLeaks(page)

    await page.goto('/login')
    await page.fill('#email', mobileUser.email)
    await page.fill('#password', mobileUser.password)
    await page.click('button[type="submit"]')
    await expect(page).toHaveURL('/', { timeout: 30000 })
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })

    const storedToken = await page.evaluate(() => sessionStorage.getItem('auth_token'))
    expect(storedToken).toBeTruthy()
    expect(storedToken).not.toBe(mobileUser.token)
    expectNoTokenLeak(page, storedToken!, leaks)

    const secondSessionBefore = await fetch(`${state.apiBase}/auth/me`, {
      headers: { Authorization: `Bearer ${mobileUser.token}` },
    })
    expect(secondSessionBefore.status).toBe(200)

    await page.getByTestId('user-menu-trigger').click()
    await page.getByRole('button', { name: 'Profile', exact: true }).click()
    const logoutAllButton = page.getByTestId('logout-all-button')
    await logoutAllButton.scrollIntoViewIfNeeded()
    await expect(logoutAllButton).toBeVisible({ timeout: 15000 })
    await expect(logoutAllButton).toBeEnabled()
    await logoutAllButton.click()

    await expect(page).toHaveURL('/login', { timeout: 20000 })
    await expect(page.getByTestId('session-notice')).toContainText('Signed out everywhere')
    await expect(page.getByRole('alertdialog')).toContainText('Signed out everywhere')
    await expectNoHorizontalScroll(page)
    expect(await page.evaluate(() => sessionStorage.getItem('auth_token') ?? '')).toBe('')
    expectNoTokenLeak(page, storedToken!, leaks)

    const secondSessionAfter = await fetch(`${state.apiBase}/auth/me`, {
      headers: { Authorization: `Bearer ${mobileUser.token}` },
    })
    expect(secondSessionAfter.status).toBe(401)
  })
})
