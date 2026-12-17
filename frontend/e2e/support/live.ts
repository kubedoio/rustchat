import { expect, type APIResponse, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createHmac } from 'node:crypto'
import { readFileSync } from 'node:fs'
import path from 'node:path'

export interface LiveUser {
  id: string
  username: string
  email: string
  displayName: string
  role: string
  token: string
}

export interface LiveChannel {
  id: string
  team_id: string
  name: string
  display_name: string
  channel_type: string
}

export interface LiveState {
  apiBase: string
  wsBase: string
  admin: LiveUser
  secondUser: LiveUser
  team: { id: string; name: string; display_name: string }
  channels: { general: LiveChannel; random: LiveChannel }
  dm: LiveChannel
}

export function liveStatePath(): string {
  return path.resolve(process.cwd(), 'e2e', '.live-state.json')
}

export function liveCredentials(): {
  admin: { email: string; password: string }
  secondUser: { email: string; password: string }
} {
  const adminEmail = process.env.E2E_ADMIN_EMAIL
  const adminPassword = process.env.E2E_ADMIN_PASSWORD
  const userEmail = process.env.E2E_USER_EMAIL
  const userPassword = process.env.E2E_USER_PASSWORD
  if (!adminEmail || !adminPassword || !userEmail || !userPassword) {
    throw new Error('live E2E credentials are missing from the environment')
  }
  return {
    admin: { email: adminEmail, password: adminPassword },
    secondUser: { email: userEmail, password: userPassword },
  }
}

export function isLiveRun(): boolean {
  return process.env.PLAYWRIGHT_LIVE === '1'
}

let cachedState: LiveState | null = null

export function loadLiveState(): LiveState {
  if (cachedState) {
    return cachedState
  }

  if (!isLiveRun()) {
    throw new Error(
      'live E2E state requested outside a live run; start the suite with scripts/e2e-live-stack.sh run'
    )
  }

  let raw: string
  try {
    raw = readFileSync(liveStatePath(), 'utf8')
  } catch (error) {
    throw new Error(
      `live E2E state is missing at ${liveStatePath()}; the Playwright global setup must run first (${String(error)})`
    )
  }

  cachedState = JSON.parse(raw) as LiveState
  return cachedState
}

function base64UrlJson(value: unknown): string {
  return Buffer.from(JSON.stringify(value)).toString('base64url')
}

/**
 * Mint a real HS256 JWT using the backend's test secret.
 *
 * The token deliberately carries no `sid`/`jti`/`ver` claims. The backend
 * accepts those legacy tokens while `AUTH_SESSION_ENFORCEMENT` is off, which
 * keeps the expiry tests independent of server-side session rows.
 */
export function mintLiveToken(options: {
  user?: Pick<LiveUser, 'id' | 'email' | 'role'>
  expiresInSeconds: number
}): string {
  const secret = process.env.E2E_JWT_SECRET
  if (!secret) {
    throw new Error('E2E_JWT_SECRET is required to mint the short-lived test token')
  }

  const state = loadLiveState()
  const user = options.user ?? state.admin
  const now = Math.floor(Date.now() / 1000)
  const header = base64UrlJson({ alg: 'HS256', typ: 'JWT' })
  const payload = base64UrlJson({
    sub: user.id,
    email: user.email,
    role: user.role,
    org_id: null,
    iat: now,
    exp: now + options.expiresInSeconds,
  })
  const signature = createHmac('sha256', secret).update(`${header}.${payload}`).digest('base64url')
  return `${header}.${payload}.${signature}`
}

/**
 * Put a real API-issued token into sessionStorage before the app boots.
 *
 * The init script only seeds once per tab: after an expiry-driven logout the
 * app navigates to `/login`, and re-seeding there would immediately restore the
 * expired token and mask the behaviour under test.
 */
export async function seedStoredToken(page: Page, token: string): Promise<void> {
  await page.addInitScript(value => {
    if (window.sessionStorage.getItem('__e2e_live_token_seeded') === '1') {
      return
    }
    window.sessionStorage.setItem('__e2e_live_token_seeded', '1')
    window.sessionStorage.setItem('auth_token', value)
  }, token)
}

/**
 * Clear the backend's per-IP rate-limit buckets.
 *
 * The backend allows 10 auth attempts and 30 WebSocket connections per minute
 * per IP and exposes no environment switch for those limits. The suite creates
 * one WebSocket per page, so consecutive live runs (and a two-user typing test)
 * can exhaust the bucket. The buckets are throwaway Redis keys in the dedicated
 * E2E stack and are reset before every test.
 */
export function clearLiveRateLimits(): void {
  if (!isLiveRun()) {
    return
  }

  try {
    if (process.env.E2E_SKIP_SERVICES === '1') {
      const redisUrl = process.env.E2E_REDIS_URL || 'redis://127.0.0.1:6379/'
      const keys = execFileSync(
        'redis-cli',
        ['-u', redisUrl, '--scan', '--pattern', 'ratelimit:*'],
        { encoding: 'utf8' }
      )
        .split('\n')
        .map(key => key.trim())
        .filter(Boolean)
      if (keys.length > 0) {
        execFileSync('redis-cli', ['-u', redisUrl, 'DEL', ...keys], { stdio: 'ignore' })
      }
      return
    }

    const composeFile = path.resolve(process.cwd(), '..', 'docker-compose.e2e.yml')
    execFileSync(
      'docker',
      [
        'compose',
        '-f',
        composeFile,
        'exec',
        '-T',
        'test-redis',
        'sh',
        '-c',
        "redis-cli --scan --pattern 'ratelimit:*' | xargs redis-cli DEL",
      ],
      { stdio: 'ignore' }
    )
  } catch (error) {
    // The stack script validates the Redis client path before the run, so a
    // failure here is a real regression: fail loudly instead of continuing
    // into confusing 429s later in the suite.
    throw new Error(
      `[live-e2e] rate-limit cleanup failed; stack script must provide a working Redis client: ${String(error)}`
    )
  }
}

const E2E_HELPER_TIMEOUT_MS = 15000

/**
 * Wait until `main.ts` has installed the VITE_E2E browser helpers.
 *
 * The import is intentionally not awaited during app bootstrap to keep the
 * production entrypoint unchanged. Specs therefore wait here, once, instead
 * of racing the dynamic import. There are no retries: a missing helper is a
 * stack configuration error and must fail with a clear message.
 */
export async function waitForLiveHelpers(page: Page): Promise<void> {
  try {
    await page.waitForFunction(
      () => typeof window.__RUSTCHAT_E2E__?.disconnectWebSocket === 'function',
      undefined,
      { timeout: E2E_HELPER_TIMEOUT_MS }
    )
  } catch (error) {
    throw new Error(
      `live E2E helpers were not installed within ${E2E_HELPER_TIMEOUT_MS}ms; ` +
        'the frontend must be served with VITE_E2E=true (start it with scripts/e2e-live-stack.sh): ' +
        String(error)
    )
  }
}

/** Open the app with a real API-issued session and wait for the shell. */
export async function openLiveApp(page: Page, token: string): Promise<void> {
  await seedStoredToken(page, token)
  await page.goto('/')
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
  await waitForLiveHelpers(page)
  await expect(page.locator('[aria-label="Message composer"]')).toBeVisible({ timeout: 30000 })
  // Fail early if the WebSocket was throttled instead of letting individual
  // send/typing assertions time out for an unrelated reason.
  await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
}

export async function selectLiveChannel(page: Page, channel: LiveChannel): Promise<void> {
  await page.locator(`[data-channel-id="${channel.id}"]`).click()
  await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
    channel.display_name || channel.name,
    { timeout: 15000 }
  )
}

export function uniqueMessage(prefix: string): string {
  return `${prefix} ${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
}

export async function liveApi<T>(
  user: Pick<LiveUser, 'token'>,
  path: string,
  init: { method?: string; body?: unknown } = {}
): Promise<T> {
  const state = loadLiveState()
  const response = await fetch(`${state.apiBase}${path}`, {
    method: init.method || 'GET',
    headers: {
      Authorization: `Bearer ${user.token}`,
      'Content-Type': 'application/json',
    },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
  })

  if (!response.ok) {
    const body = await response.text().catch(() => '')
    throw new Error(
      `live API ${init.method || 'GET'} ${path} failed: HTTP ${response.status} ${body}`
    )
  }

  return (await response.json()) as T
}

export async function livePostCount(
  user: Pick<LiveUser, 'token'>,
  channelId: string,
  message: string
): Promise<number> {
  const path = `/channels/${channelId}/posts?limit=100`
  const { messages } = await liveApi<{ messages: Array<{ message: string }> }>(user, path)
  return messages.filter(post => post.message === message).length
}

/** Match the POST /posts response whose request body carries `message`. */
export function isPostResponseFor(response: APIResponse, message: string): boolean {
  const request = response.request()
  try {
    return (
      request.method() === 'POST' &&
      new URL(response.url()).pathname.endsWith('/posts') &&
      (request.postDataJSON() as { message?: string } | null)?.message === message
    )
  } catch {
    return false
  }
}

/**
 * Forward live WebSocket traffic while optionally dropping or injecting a frame.
 * Call at most once per page: Playwright has no `unrouteWebSocket` API, so page
 * teardown clears the tap (and `page.unrouteAll()` does not remove it).
 */
export async function tapLiveWebSocket(page: Page) {
  let dropMessage: string | null = null
  let dropped = false
  let sendToPage: ((frame: string) => void) | null = null
  const serverFrames: string[] = []
  const clientFrames: string[] = []
  const urls: string[] = []
  await page.routeWebSocket(/\/api\/v4\/websocket/, ws => {
    urls.push(ws.url())
    const server = ws.connectToServer()
    sendToPage = frame => ws.send(frame)
    ws.onMessage(message => {
      clientFrames.push(String(message))
      server.send(message)
    })
    server.onMessage(message => {
      const text = String(message)
      serverFrames.push(text)
      if (dropMessage && text.includes('"event":"posted"') && text.includes(dropMessage)) {
        dropped = true
        return
      }
      ws.send(message)
    })
  })
  return {
    urls,
    serverFrames,
    clientFrames,
    dropped: () => dropped,
    setDropMessage: (message: string | null) => {
      dropMessage = message
      if (message !== null) dropped = false
    },
    sendToPage: (frame: string) => {
      if (!sendToPage) throw new Error('live websocket is not connected')
      sendToPage(frame)
    },
  }
}

/**
 * Reset a real user's notification/display/sidebar preferences to a known
 * baseline. The settings parity snapshots are captured from these values, so
 * every run starts from the same server-side state instead of whatever a
 * previous run happened to leave behind.
 */
export async function resetLivePreferences(
  user: Pick<LiveUser, 'token'>,
  preferences: Record<string, unknown>
): Promise<void> {
  await liveApi(user, '/users/me/preferences', { method: 'PUT', body: preferences })
}

/**
 * Reset the real Mattermost-compatible appearance preferences
 * (`rustchat_display`: theme/font/font_size) through the v4 API.
 */
export async function resetLiveAppearance(
  user: Pick<LiveUser, 'token'>,
  appearance: { theme: string; font: string; fontSize: number }
): Promise<void> {
  const state = loadLiveState()
  const v4Base = state.apiBase.replace(/\/api\/v1\/?$/, '/api/v4')
  const preferences = [
    { user_id: 'me', category: 'rustchat_display', name: 'theme', value: appearance.theme },
    { user_id: 'me', category: 'rustchat_display', name: 'font', value: appearance.font },
    {
      user_id: 'me',
      category: 'rustchat_display',
      name: 'font_size',
      value: String(appearance.fontSize),
    },
  ]
  const response = await fetch(`${v4Base}/users/me/preferences`, {
    method: 'PUT',
    headers: {
      Authorization: `Bearer ${user.token}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(preferences),
  })

  if (!response.ok) {
    const body = await response.text().catch(() => '')
    throw new Error(
      `live API PUT /users/me/preferences (appearance) failed: HTTP ${response.status} ${body}`
    )
  }
}

/** Update the real presence/custom status of a live user through the public API. */
export async function setLiveUserStatus(
  user: Pick<LiveUser, 'token'>,
  status: { presence: string; text?: string; emoji?: string }
): Promise<void> {
  await liveApi(user, '/users/me/status', {
    method: 'PUT',
    body: {
      status: status.presence,
      text: status.text ?? '',
      emoji: status.emoji ?? '',
    },
  })
}

/** Mark every channel read for a live user so unread assertions start from zero. */
export async function markAllLiveRead(user: Pick<LiveUser, 'token'>): Promise<void> {
  await liveApi(user, '/unreads/mark_all_read', { method: 'POST', body: {} })
}

/** Create a real post as the given live user (used to simulate another client). */
export async function sendLiveMessage(
  user: Pick<LiveUser, 'token'>,
  channelId: string,
  message: string,
  rootId?: string
): Promise<{ id: string; channel_id: string; message: string }> {
  const body =
    rootId === undefined
      ? { channel_id: channelId, message }
      : { channel_id: channelId, message, root_post_id: rootId }
  return await liveApi(user, `/channels/${channelId}/posts`, {
    method: 'POST',
    body,
  })
}
