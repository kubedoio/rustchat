import { normalizeEntityId } from '@/utils/idCompat'
import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'
export type NotificationTarget = { channelId: string; postId?: string }
const PENDING_TARGET_KEY = 'rustchat_pending_notification_target'
export const PERMISSION_EVENT = 'rustchat-notification-permission'
export const notifyPerm = () => window.dispatchEvent(new Event(PERMISSION_EVENT))
function normalizeId(value: unknown): string | null {
  if (typeof value !== 'string' || value.trim() !== value) return null
  const normalized = normalizeEntityId(value)
  return normalized && /^[A-Za-z0-9_-]{1,128}$/.test(normalized) ? normalized : null
}
export function normalizeNotificationTarget(input: unknown): NotificationTarget | null {
  const v = (typeof input === 'object' && input ? input : {}) as Record<string, unknown>
  const channelId = normalizeId(v.channelId ?? v.channel_id),
    postId = normalizeId(v.postId ?? v.post_id)
  return channelId ? (postId ? { channelId, postId } : { channelId }) : null
}
export const buildNotificationTargetUrl = ({ channelId, postId }: NotificationTarget) =>
  `/channels/${encodeURIComponent(channelId)}${postId ? `?post=${encodeURIComponent(postId)}` : ''}`
export function resolveNotificationTarget(loc: string | { pathname: string; search?: string }) {
  try {
    const p = typeof loc === 'string' ? new URL(loc, 'http://localhost') : loc
    const q = new URLSearchParams(p.search ?? '')
    const raw = p.pathname.match(/^\/channels\/([^/]+)\/?$/)?.[1]
    return normalizeNotificationTarget({
      channelId:
        normalizeId(raw && decodeURIComponent(raw)) ?? q.get('channel') ?? q.get('channel_id'),
      postId: q.get('post') ?? q.get('post_id'),
    })
  } catch {
    return null
  }
}
const sessionStorageOrNull = () => (typeof sessionStorage === 'undefined' ? null : sessionStorage)
export function storePendingTarget(target: NotificationTarget, storage = sessionStorageOrNull()) {
  try {
    storage?.setItem(PENDING_TARGET_KEY, JSON.stringify(target))
  } catch {} // eslint-disable-line no-empty
}
export function consumePendingTarget(storage = sessionStorageOrNull()): NotificationTarget | null {
  try {
    const raw = storage?.getItem(PENDING_TARGET_KEY)
    storage?.removeItem(PENDING_TARGET_KEY)
    return raw ? normalizeNotificationTarget(JSON.parse(raw)) : null
  } catch {
    return null
  }
}
export const takePendingTarget = (authenticated: boolean, storage = sessionStorageOrNull()) =>
  authenticated ? consumePendingTarget(storage) : null
export function showDesktopNotification(title: string, body: string, target: NotificationTarget) {
  if (typeof Notification === 'undefined') return null
  const notification = new Notification(title, { body, icon: '/favicon.ico' })
  notification.onclick = () => {
    window.focus?.()
    window.location.assign(buildNotificationTargetUrl(target))
    notification.close?.()
  }
  return notification
}
export async function focusDeepLinkPost(
  postId: string,
  { timeoutMs = 10000, pollMs = 50 }: { timeoutMs?: number; pollMs?: number } = {}
): Promise<boolean> {
  if (typeof document === 'undefined') return false
  const id = normalizeEntityId(postId) ?? postId,
    end = Date.now() + timeoutMs
  while (Date.now() <= end) {
    const element = document.querySelector<HTMLElement>(
      `[data-message-id="${id}"], [data-message-id="${postId}"]`
    )
    if (element) {
      element.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      element.tabIndex = -1
      element.dataset.deepLinkHighlighted = 'true'
      element.classList.add('ring-1', 'ring-brand/20', 'bg-brand/5')
      element.focus({ preventScroll: true })
      return true
    }
    await new Promise(r => setTimeout(r, pollMs))
  }
  return false
}
export const WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const DEVICE_ENDPOINT = `${API_V4_BASE}/users/sessions/device`
type DeviceOptions = { token: string; storage?: Storage | null; fetchImpl?: typeof fetch } & {
  timeoutMs?: number
}
type NotificationPrefs = { notify_desktop?: string | null; notify_push?: string | null }
function readDeviceId(storage?: Storage | null): string | null {
  try {
    const target = storage === undefined ? (globalThis.localStorage ?? null) : storage
    return target?.getItem(WEB_DEVICE_ID_KEY)?.trim() || null
  } catch {
    return null
  }
}
export function getOrCreateDeviceId(storage?: Storage | null): string {
  const existing = readDeviceId(storage)
  if (existing) return existing
  const uuid = globalThis.crypto?.randomUUID?.()
  let created = uuid ? `web-${uuid}` : ''
  if (!created) {
    const b = new Uint8Array(16)
    if (globalThis.crypto?.getRandomValues) globalThis.crypto.getRandomValues(b)
    else for (let i = 16; i--;) b[i] = Math.floor(Math.random() * 256)
    b[6] = (b[6]! & 15) | 64
    b[8] = (b[8]! & 63) | 128
    const h = Array.from(b, x => x.toString(16).padStart(2, '0')).join('')
    created = `web-${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`
  }
  const target = storage === undefined ? (globalThis.localStorage ?? null) : storage
  try {
    target?.setItem(WEB_DEVICE_ID_KEY, created)
  } catch {} // eslint-disable-line no-empty
  return created
}
export function isNotificationDeliveryEnabled(p: NotificationPrefs | null | undefined) {
  return !!p && [p.notify_desktop, p.notify_push].some(v => (v ?? 'mentions') !== 'none')
}
async function sendDeviceRequest(
  action: string,
  method: string,
  body: Record<string, string>,
  options: DeviceOptions
) {
  const fetchImpl = options.fetchImpl ?? globalThis.fetch?.bind(globalThis)
  if (!options.token || !fetchImpl) return false
  const c = typeof AbortController === 'function' ? new AbortController() : null
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const response = await Promise.race([
      fetchImpl(DEVICE_ENDPOINT, {
        method,
        headers: { Authorization: `Bearer ${options.token}`, 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
        keepalive: true,
        signal: c?.signal,
      }),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => (c?.abort(), reject(Error('timeout'))), options.timeoutMs ?? 5000)
      }),
    ])
    if (timer) clearTimeout(timer)
    if (response.ok) return true
    log.warn('Device registration request failed', { action, status: response.status })
  } catch (error) {
    if (timer) clearTimeout(timer)
    const errorName = error instanceof Error ? error.name : 'unknown'
    log.warn('Device registration failed', { action, errorName })
  }
  return false
}
export function attachCurrentDevice(options: DeviceOptions): Promise<boolean> {
  const deviceId = getOrCreateDeviceId(options.storage)
  return sendDeviceRequest('register', 'POST', { device_id: deviceId, platform: 'web' }, options)
}
export function detachCurrentDevice(options: DeviceOptions): Promise<boolean> {
  const deviceId = readDeviceId(options.storage)
  if (!deviceId) return Promise.resolve(false)
  return sendDeviceRequest('detach', 'DELETE', { device_id: deviceId }, options)
}
export function syncCurrentDevice(
  options: DeviceOptions & { permission?: string | null; preferences?: NotificationPrefs | null }
): Promise<boolean> {
  if (!options.token || !options.preferences) return Promise.resolve(false)
  const on = options.permission === 'granted' && isNotificationDeliveryEnabled(options.preferences)
  return on ? attachCurrentDevice(options) : detachCurrentDevice(options)
}
