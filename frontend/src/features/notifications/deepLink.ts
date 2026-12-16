// Deep links route directly to channel/post routes and never call
// POST /notifications/ack, which the capability manifest marks unsupported (501).
import { normalizeEntityId } from '@/utils/idCompat'
export type NotificationTarget = { channelId: string; postId?: string }
const PENDING_TARGET_KEY = 'rustchat_pending_notification_target'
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
  } catch {
    // Storage can be unavailable in private browsing or tests.
  }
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
