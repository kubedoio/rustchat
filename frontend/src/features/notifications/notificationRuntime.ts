import { normalizeEntityId } from '@/utils/idCompat'
import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'
export type NotificationTarget = { channelId: string; postId?: string }
export const PERMISSION_EVENT = 'rustchat-notification-permission',
  WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const KEY = 'rustchat_pending_notification_target',
  ENDPOINT = `${API_V4_BASE}/users/sessions/device`
const ss = () => globalThis.sessionStorage ?? null
const ls = (s?: Storage | null) => (s === undefined ? globalThis.localStorage : s)
function safe<T>(fn: () => T, fallback: T): T {
  try {
    return fn()
  } catch {
    return fallback
  }
}
export const notifyPerm = () => window.dispatchEvent(new Event(PERMISSION_EVENT))
const normId = (v: unknown) => {
  const n = typeof v === 'string' && v.trim() === v ? normalizeEntityId(v) : null
  return n && /^[A-Za-z0-9_-]{1,128}$/.test(n) ? n : null
}
export const normalizeNotificationTarget = (input: unknown): NotificationTarget | null => {
  const v = (typeof input === 'object' && input ? input : {}) as Record<string, unknown>,
    c = normId(v.channelId ?? v.channel_id),
    p = normId(v.postId ?? v.post_id)
  return c ? (p ? { channelId: c, postId: p } : { channelId: c }) : null
}
export const buildNotificationTargetUrl = ({ channelId, postId }: NotificationTarget) =>
  `/channels/${encodeURIComponent(channelId)}${postId ? `?post=${encodeURIComponent(postId)}` : ''}`
export const resolveNotificationTarget = (loc: string | { pathname: string; search?: string }) =>
  safe(() => {
    const p = typeof loc === 'string' ? new URL(loc, 'http://localhost') : loc,
      q = new URLSearchParams(p.search ?? ''),
      raw = p.pathname.match(/^\/channels\/([^/]+)\/?$/)?.[1]
    return normalizeNotificationTarget({
      channelId: normId(raw && decodeURIComponent(raw)) ?? q.get('channel') ?? q.get('channel_id'),
      postId: q.get('post') ?? q.get('post_id'),
    })
  }, null)
export const storePendingTarget = (t: NotificationTarget, s = ss()) =>
  safe(() => (s?.setItem(KEY, JSON.stringify(t)), undefined), undefined)
export const consumePendingTarget = (s = ss()): NotificationTarget | null =>
  safe(() => {
    const raw = s?.getItem(KEY)
    s?.removeItem(KEY)
    return raw ? normalizeNotificationTarget(JSON.parse(raw)) : null
  }, null)
export const takePendingTarget = (a: boolean, s = ss()) => (a ? consumePendingTarget(s) : null)
export function showDesktopNotification(title: string, body: string, target: NotificationTarget) {
  if (typeof Notification === 'undefined') return null
  const n = new Notification(title, { body, icon: '/favicon.ico' }),
    u = buildNotificationTargetUrl(target)
  n.onclick = () => (window.focus?.(), window.location.assign(u), n.close?.())
  return n
}
type FocusOpts = { timeoutMs?: number; pollMs?: number }
export async function focusDeepLinkPost(postId: string, o: FocusOpts = {}) {
  if (typeof document === 'undefined') return false
  const { timeoutMs = 10000, pollMs = 50 } = o,
    id = normalizeEntityId(postId) ?? postId,
    sel = `[data-message-id="${id}"], [data-message-id="${postId}"]`
  for (const end = Date.now() + timeoutMs; Date.now() <= end;) {
    const el = document.querySelector<HTMLElement>(sel)
    if (el) {
      el.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      el.tabIndex = -1
      el.dataset.deepLinkHighlighted = 'true'
      el.classList.add('ring-1', 'ring-brand/20', 'bg-brand/5')
      el.focus({ preventScroll: true })
      return true
    }
    await new Promise(r => setTimeout(r, pollMs))
  }
  return false
}
type F = typeof fetch
type Opts = { token: string; storage?: Storage | null; fetchImpl?: F; timeoutMs?: number }
type Prefs = { notify_desktop?: string | null; notify_push?: string | null }
type SyncOpts = Opts & { permission?: string | null; preferences?: Prefs | null }
const readDeviceId = (s = ls()) => safe(() => s?.getItem(WEB_DEVICE_ID_KEY)?.trim() || null, null)
const newDeviceId = () => {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return `web-${uuid}`
  const b = new Uint8Array(16)
  if (globalThis.crypto?.getRandomValues) globalThis.crypto.getRandomValues(b)
  else for (let i = 16; i--;) b[i] = Math.floor(Math.random() * 256)
  b[6] = (b[6]! & 15) | 64
  b[8] = (b[8]! & 63) | 128
  const h = Array.from(b, x => x.toString(16).padStart(2, '0')).join('')
  return `web-${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`
}
export function getOrCreateDeviceId(storage = ls()): string {
  const id = readDeviceId(storage) ?? newDeviceId()
  return safe(() => (storage?.setItem(WEB_DEVICE_ID_KEY, id), id), id)
}
export const isNotificationDeliveryEnabled = (p: Prefs | null | undefined) =>
  !!p && [p.notify_desktop, p.notify_push].some(v => (v ?? 'mentions') !== 'none')
async function send(a: string, m: string, b: Record<string, string>, o: Opts) {
  const f = o.fetchImpl ?? globalThis.fetch?.bind(globalThis)
  if (!o.token || !f || !b.device_id) return false
  const c = typeof AbortController === 'function' ? new AbortController() : null
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const r = await Promise.race([
      f(ENDPOINT, {
        method: m,
        headers: { Authorization: `Bearer ${o.token}`, 'Content-Type': 'application/json' },
        body: JSON.stringify(b),
        keepalive: true,
        signal: c?.signal,
      }),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => (c?.abort(), reject(Error('timeout'))), o.timeoutMs ?? 5000)
      }),
    ])
    if (r.ok) return true
    log.warn('Device registration request failed', { action: a, status: r.status })
  } catch (error) {
    const errorName = (error as Error)?.name ?? 'unknown'
    log.warn('Device registration failed', { action: a, errorName })
  } finally {
    if (timer) clearTimeout(timer)
  }
  return false
}
export const attachCurrentDevice = (o: Opts) =>
  send('register', 'POST', { device_id: getOrCreateDeviceId(o.storage), platform: 'web' }, o)
export const detachCurrentDevice = (o: Opts) =>
  send('detach', 'DELETE', { device_id: readDeviceId(o.storage) ?? '' }, o)
export const syncCurrentDevice = (o: SyncOpts) => {
  if (!o.token || !o.preferences) return Promise.resolve(false)
  const on = o.permission === 'granted' && isNotificationDeliveryEnabled(o.preferences)
  return on ? attachCurrentDevice(o) : detachCurrentDevice(o)
}
