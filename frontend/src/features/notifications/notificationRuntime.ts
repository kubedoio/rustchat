import { normalizeEntityId } from '@/utils/idCompat'
import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'
export type NotificationTarget = { channelId: string; postId?: string }
type FocusOpts = { timeoutMs?: number; pollMs?: number }
type Fetch = typeof fetch
type DeviceOpts = { token: string; storage?: Storage | null; fetchImpl?: Fetch; timeoutMs?: number }
type Prefs = { notify_desktop?: string | null; notify_push?: string | null }
type SyncOpts = DeviceOpts & { permission?: string | null; preferences?: Prefs | null }
export const PERMISSION_EVENT = 'rustchat-notification-permission'
export const WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const PENDING_KEY = 'rustchat_pending_notification_target'
function safe<T>(fn: () => T, fallback: T): T {
  try {
    return fn()
  } catch {
    return fallback
  }
}
const sessionStore = () => safe(() => globalThis.sessionStorage ?? null, null)
const localStorageFor = (storage?: Storage | null) =>
  storage === undefined ? safe(() => globalThis.localStorage ?? null, null) : storage
const validId = (value: unknown) => normalizeEntityId(value)?.match(/^[\w-]{1,128}$/)?.[0] ?? null
export const notifyPerm = () => window.dispatchEvent(new Event(PERMISSION_EVENT))
export function normalizeNotificationTarget(input: unknown): NotificationTarget | null {
  const value = (typeof input === 'object' && input ? input : {}) as Record<string, unknown>
  const channelId = validId(value.channelId ?? value.channel_id)
  const postId = validId(value.postId ?? value.post_id)
  return channelId ? (postId ? { channelId, postId } : { channelId }) : null
}
export const buildNotificationTargetUrl = ({ channelId, postId }: NotificationTarget) =>
  `/channels/${encodeURIComponent(channelId)}${postId ? `?post=${encodeURIComponent(postId)}` : ''}`
export const resolveNotificationTarget = (value: string | { pathname: string; search?: string }) =>
  safe(() => {
    const parsed = typeof value === 'string' ? new URL(value, 'http://localhost') : value
    const query = new URLSearchParams(parsed.search ?? '')
    const rawId = parsed.pathname.match(/^\/channels\/([^/]+)\/?$/)?.[1]
    const pathId = validId(rawId && decodeURIComponent(rawId))
    const channelId = pathId ?? query.get('channel') ?? query.get('channel_id')
    const postId = query.get('post') ?? query.get('post_id')
    return normalizeNotificationTarget({ channelId, postId })
  }, null)
export const storePendingTarget = (target: NotificationTarget, storage = sessionStore()) =>
  safe(() => storage?.setItem(PENDING_KEY, JSON.stringify(target)), undefined)
export const consumePendingTarget = (storage = sessionStore()): NotificationTarget | null =>
  safe(() => {
    const raw = storage?.getItem(PENDING_KEY)
    storage?.removeItem(PENDING_KEY)
    return raw ? normalizeNotificationTarget(JSON.parse(raw)) : null
  }, null)
export const takePendingTarget = (active: boolean, storage = sessionStore()) =>
  active ? consumePendingTarget(storage) : null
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
export async function focusDeepLinkPost(postId: string, options: FocusOpts = {}) {
  if (typeof document === 'undefined') return false
  const normalizedId = normalizeEntityId(postId) ?? postId
  const selector = `[data-message-id="${normalizedId}"], [data-message-id="${postId}"]`
  for (const deadline = Date.now() + (options.timeoutMs ?? 10000); Date.now() <= deadline;) {
    const element = document.querySelector<HTMLElement>(selector)
    if (element) {
      element.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      element.tabIndex = -1
      element.dataset.deepLinkHighlighted = 'true'
      element.classList.add('ring-1', 'ring-brand/20', 'bg-brand/5')
      element.focus({ preventScroll: true })
      return true
    }
    await new Promise(resolve => setTimeout(resolve, options.pollMs ?? 50))
  }
  return false
}
const readDeviceId = (storage = localStorageFor()) =>
  safe(() => storage?.getItem(WEB_DEVICE_ID_KEY)?.trim() || null, null)
function generateDeviceId() {
  if (globalThis.crypto?.randomUUID) return `web-${globalThis.crypto.randomUUID()}`
  const bytes = Uint8Array.from({ length: 16 }, () => Math.floor(Math.random() * 256))
  globalThis.crypto?.getRandomValues?.(bytes)
  bytes[6] = (bytes[6]! & 15) | 64
  bytes[8] = (bytes[8]! & 63) | 128
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('')
  return hex.replace(/(.{8})(.{4})(.{4})(.{4})(.+)/, 'web-$1-$2-$3-$4-$5')
}
export function getOrCreateDeviceId(storage = localStorageFor()): string {
  const id = readDeviceId(storage) ?? safe(generateDeviceId, 'web-unavailable')
  safe(() => storage?.setItem(WEB_DEVICE_ID_KEY, id), undefined)
  return id
}
export const isNotificationDeliveryEnabled = (prefs?: Prefs | null) =>
  !!prefs && [prefs.notify_desktop, prefs.notify_push].some(value => value !== 'none')
async function sendDevice(register: boolean, opts: DeviceOpts) {
  const id = register ? getOrCreateDeviceId(opts.storage) : readDeviceId(opts.storage)
  const fetchImpl = opts.fetchImpl ?? globalThis.fetch?.bind(globalThis)
  if (!opts.token || !fetchImpl || !id) return false
  const action = register ? 'register' : 'detach'
  const body = { device_id: id, platform: register ? 'web' : undefined }
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error('timeout')), opts.timeoutMs ?? 5000)
    })
    const request = fetchImpl(`${API_V4_BASE}/users/sessions/device`, {
      method: register ? 'POST' : 'DELETE',
      headers: { Authorization: `Bearer ${opts.token}`, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
      keepalive: true,
      signal: controller?.signal,
    })
    const response = await Promise.race([request, timeout])
    if (response.ok) return true
    log.warn('Device registration request failed', { action, status: response.status })
  } catch (error) {
    controller?.abort()
    log.warn('Device registration failed', { action, errorName: (error as Error)?.name ?? 'Error' })
  } finally {
    clearTimeout(timer)
  }
  return false
}
let syncGeneration = 0
let syncQueue: Promise<boolean> = Promise.resolve(false)
const enqueueSync = (run: () => Promise<boolean>) => {
  const generation = ++syncGeneration
  syncQueue = syncQueue.catch(() => false).then(() => generation === syncGeneration && run())
  return syncQueue
}
export const attachCurrentDevice = (opts: DeviceOpts) => enqueueSync(() => sendDevice(true, opts))
export const detachCurrentDevice = (opts: DeviceOpts) => enqueueSync(() => sendDevice(false, opts))
export function syncCurrentDevice(opts: SyncOpts) {
  if (!opts.token || !opts.preferences) return Promise.resolve(false)
  const enabled = opts.permission === 'granted' && isNotificationDeliveryEnabled(opts.preferences)
  return enqueueSync(() => sendDevice(enabled, opts))
}
