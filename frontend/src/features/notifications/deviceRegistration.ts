import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'
export const WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const DEVICE_ENDPOINT = `${API_V4_BASE}/users/sessions/device`
type DeviceOptions = {
  token: string
  storage?: Storage | null
  fetchImpl?: typeof fetch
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
  } catch {
    // Keep returning the in-memory id when storage is unavailable.
  }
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
