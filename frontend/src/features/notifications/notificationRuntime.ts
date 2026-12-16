// Deep links route directly to channel/post routes; /notifications/ack is unsupported (501).
import { normalizeEntityId } from '@/utils/idCompat'
import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'
export type NotificationTarget = { channelId: string; postId?: string }
const PENDING_TARGET_KEY = 'rustchat_pending_notification_target'
export const PERMISSION_EVENT = 'rustchat-notification-permission'
export const notifyPermissionChange = () => window.dispatchEvent(new Event(PERMISSION_EVENT))
const ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/
function normalizeId(value: unknown): string | null {
  if (typeof value !== 'string' || value.trim() !== value) return null
  const normalized = normalizeEntityId(value)
  return normalized && ID_PATTERN.test(normalized) ? normalized : null
}
export function normalizeNotificationTarget(input: unknown): NotificationTarget | null {
  const value = (input && typeof input === 'object' ? input : {}) as Record<string, unknown>
  const channelId = normalizeId(value.channelId ?? value.channel_id)
  if (!channelId) return null
  const postId = normalizeId(value.postId ?? value.post_id)
  return postId ? { channelId, postId } : { channelId }
}
export function buildNotificationTargetUrl(target: NotificationTarget): string {
  const path = `/channels/${encodeURIComponent(target.channelId)}`
  return target.postId ? `${path}?post=${encodeURIComponent(target.postId)}` : path
}
export function resolveNotificationTarget(
  location: string | { pathname: string; search?: string }
): NotificationTarget | null {
  try {
    const parsed = typeof location === 'string' ? new URL(location, 'http://localhost') : location
    const params = new URLSearchParams(parsed.search ?? '')
    const match = parsed.pathname.match(/^\/channels\/([^/]+)\/?$/)
    const raw = match?.[1] ? decodeURIComponent(match[1]) : undefined
    return normalizeNotificationTarget({
      channelId: normalizeId(raw) ?? params.get('channel') ?? params.get('channel_id'),
      postId: params.get('post') ?? params.get('post_id'),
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
  options: { document?: Document; timeoutMs?: number; pollMs?: number } = {}
): Promise<boolean> {
  const doc = options.document ?? (typeof document === 'undefined' ? null : document)
  if (!doc) return false
  const id = normalizeEntityId(postId) ?? postId
  const deadline = Date.now() + (options.timeoutMs ?? 10000),
    pollMs = options.pollMs ?? 50
  while (Date.now() <= deadline) {
    const element = doc.querySelector<HTMLElement>(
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
    await new Promise(resolve => setTimeout(resolve, pollMs))
  }
  return false
}
export const WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const DEVICE_ENDPOINT = `${API_V4_BASE}/users/sessions/device`
type DeviceOptions = { token: string; storage?: Storage | null; fetchImpl?: typeof fetch } & {
  timeoutMs?: number
}
type NotificationPrefs = { notify_desktop?: string | null; notify_push?: string | null }
let memoryDeviceId: string | null = null
function readDeviceId(storage?: Storage | null): string | null {
  try {
    const target = storage === undefined ? (globalThis.localStorage ?? null) : storage
    return target ? target.getItem(WEB_DEVICE_ID_KEY)?.trim() || null : memoryDeviceId
  } catch {
    return memoryDeviceId
  }
}
export function getOrCreateDeviceId(storage?: Storage | null): string {
  const existing = readDeviceId(storage)
  if (existing) return existing
  const created = `web-${globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2)}`
  memoryDeviceId = created
  try {
    const target = storage === undefined ? (globalThis.localStorage ?? null) : storage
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
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const response = await Promise.race([
      fetchImpl(DEVICE_ENDPOINT, {
        method,
        headers: { Authorization: `Bearer ${options.token}`, 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
        keepalive: true,
        signal: controller?.signal,
      }),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          controller?.abort()
          reject(new Error('timeout'))
        }, options.timeoutMs ?? 5000)
      }),
    ])
    if (response.ok) return true
    log.warn('Device registration request failed', { action, status: response.status })
  } catch (error) {
    const errorName = error instanceof Error ? error.name : 'unknown'
    log.warn('Device registration failed', { action, errorName })
  } finally {
    if (timer) clearTimeout(timer)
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
