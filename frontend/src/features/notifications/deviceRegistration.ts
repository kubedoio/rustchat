import { API_V4_BASE } from '@/constants'
import { log } from '@/utils/log'

export const WEB_DEVICE_ID_KEY = 'rustchat_web_device_id'
const DEVICE_ENDPOINT = `${API_V4_BASE}/users/sessions/device`
type DeviceOptions = { token: string; storage?: Storage | null; fetchImpl?: typeof fetch }
type NotificationPrefs = { notify_desktop?: string | null; notify_push?: string | null }
export type DeviceSyncOptions = DeviceOptions & {
  permission?: NotificationPermission | string | null
  preferences?: NotificationPrefs | null
}
let memoryDeviceId: string | null = null
function storageOrNull(storage?: Storage | null): Storage | null {
  if (storage !== undefined) return storage
  try {
    return typeof localStorage === 'undefined' ? null : localStorage
  } catch {
    return null
  }
}
function readDeviceId(storage: Storage | null): string | null {
  if (!storage) return memoryDeviceId
  try {
    return storage.getItem(WEB_DEVICE_ID_KEY)?.trim() || null
  } catch {
    return memoryDeviceId
  }
}
export function getOrCreateDeviceId(storage?: Storage | null): string {
  const target = storageOrNull(storage)
  const existing = readDeviceId(target)
  if (existing) return existing
  const uuid =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`
  const created = `web:${uuid}`
  memoryDeviceId = created
  try {
    target?.setItem(WEB_DEVICE_ID_KEY, created)
  } catch {
    // Keep the in-memory fallback when storage is unavailable.
  }
  return created
}
export function isNotificationDeliveryEnabled(prefs: NotificationPrefs | null | undefined) {
  if (!prefs) return false
  return [prefs.notify_desktop, prefs.notify_push].some(value => (value ?? 'mentions') !== 'none')
}
async function sendDeviceRequest(
  action: 'register' | 'detach',
  method: 'POST' | 'DELETE',
  body: Record<string, string>,
  options: DeviceOptions
): Promise<boolean> {
  if (!options.token) return false
  const fetchImpl =
    options.fetchImpl ??
    (typeof globalThis.fetch === 'function' ? globalThis.fetch.bind(globalThis) : null)
  if (!fetchImpl) return false
  try {
    const response = await fetchImpl(DEVICE_ENDPOINT, {
      method,
      headers: { Authorization: `Bearer ${options.token}`, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    })
    if (response.ok) return true
    log.warn('Device registration request failed', { action, status: response.status })
  } catch (error) {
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
  const deviceId = readDeviceId(storageOrNull(options.storage))
  if (!deviceId) return Promise.resolve(false)
  return sendDeviceRequest('detach', 'DELETE', { device_id: deviceId }, options)
}
export function syncCurrentDevice(options: DeviceSyncOptions): Promise<boolean> {
  if (!options.token || !options.preferences) return Promise.resolve(false)
  const enabled =
    options.permission === 'granted' && isNotificationDeliveryEnabled(options.preferences)
  return enabled ? attachCurrentDevice(options) : detachCurrentDevice(options)
}
