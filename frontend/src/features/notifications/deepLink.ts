// Deep links route directly to channel/post routes and never call
// POST /notifications/ack, which the capability manifest marks unsupported (501).
export type NotificationTarget = { channelId: string; postId?: string }
const PENDING_TARGET_KEY = 'rustchat_pending_notification_target'
const ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/
function normalizeId(value: string | null | undefined): string | null {
  return value && value.trim() === value && ID_PATTERN.test(value) ? value : null
}
export function buildNotificationTargetUrl(target: NotificationTarget): string {
  const path = `/channels/${encodeURIComponent(target.channelId)}`
  return target.postId ? `${path}?post=${encodeURIComponent(target.postId)}` : path
}
export function resolveNotificationTarget(
  location: string | { pathname: string; search?: string }
): NotificationTarget | null {
  let pathname: string
  let search = ''
  if (typeof location === 'string') {
    try {
      const parsed = new URL(location, 'http://localhost')
      pathname = parsed.pathname
      search = parsed.search
    } catch {
      return null
    }
  } else {
    pathname = location.pathname
    search = location.search ?? ''
  }
  const params = new URLSearchParams(search)
  const match = pathname.match(/^\/channels\/([^/]+)\/?$/)
  let pathChannel: string | null = null
  if (match?.[1]) {
    try {
      pathChannel = normalizeId(decodeURIComponent(match[1]))
    } catch {
      pathChannel = null
    }
  }
  const channelId =
    pathChannel ?? normalizeId(params.get('channel')) ?? normalizeId(params.get('channel_id'))
  if (!channelId) return null
  const postId = normalizeId(params.get('post')) ?? normalizeId(params.get('post_id')) ?? undefined
  return postId ? { channelId, postId } : { channelId }
}
function sessionStorageOrNull(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage
  } catch {
    return null
  }
}
export function storePendingTarget(target: NotificationTarget, storage = sessionStorageOrNull()) {
  try {
    storage?.setItem(PENDING_TARGET_KEY, JSON.stringify(target))
  } catch {
    // Storage can be unavailable in private browsing or tests.
  }
}
export function consumePendingTarget(storage = sessionStorageOrNull()): NotificationTarget | null {
  if (!storage) return null
  try {
    const raw = storage.getItem(PENDING_TARGET_KEY)
    if (!raw) return null
    storage.removeItem(PENDING_TARGET_KEY)
    const parsed = JSON.parse(raw) as Partial<NotificationTarget>
    const channelId = normalizeId(parsed.channelId)
    if (!channelId) return null
    const postId = normalizeId(parsed.postId)
    return postId ? { channelId, postId } : { channelId }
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
  const documentRef = options.document ?? (typeof document === 'undefined' ? null : document)
  if (!documentRef) return false
  const deadline = Date.now() + (options.timeoutMs ?? 10000)
  const pollMs = options.pollMs ?? 50
  while (Date.now() <= deadline) {
    const element = Array.from(documentRef.querySelectorAll<HTMLElement>('[data-message-id]')).find(
      el => el.dataset.messageId === postId
    )
    if (element) {
      element.scrollIntoView?.({ behavior: 'smooth', block: 'center' })
      element.tabIndex = -1
      element.dataset.deepLinkHighlighted = 'true'
      element.classList.add('ring-1', 'ring-brand/20', 'bg-brand/5')
      element.focus({ preventScroll: true })
      return true
    }
    if (typeof setTimeout !== 'function') break
    await new Promise(resolve => setTimeout(resolve, pollMs))
  }
  return false
}
