import { afterEach, describe, expect, it, vi } from 'vitest'
import { log } from '@/utils/log'
import {
  WEB_DEVICE_ID_KEY,
  attachCurrentDevice,
  detachCurrentDevice,
  getOrCreateDeviceId,
  isNotificationDeliveryEnabled,
  syncCurrentDevice,
} from './deviceRegistration'
import {
  buildNotificationTargetUrl,
  consumePendingTarget as consumePendingNotificationTarget,
  focusDeepLinkPost,
  normalizeNotificationTarget,
  resolveNotificationTarget,
  showDesktopNotification,
  storePendingTarget as storePendingNotificationTarget,
} from './deepLink'

function fakeStorage(initial: Record<string, string> = {}): Storage {
  const data = new Map(Object.entries(initial))
  return {
    get length() {
      return data.size
    },
    clear: () => data.clear(),
    getItem: (key: string) => data.get(key) ?? null,
    key: (index: number) => Array.from(data.keys())[index] ?? null,
    removeItem: (key: string) => {
      data.delete(key)
    },
    setItem: (key: string, value: string) => {
      data.set(key, String(value))
    },
  }
}

function fakeResponse(ok = true, status = 200): Response {
  return { ok, status } as Response
}

afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  document.body.innerHTML = ''
})

describe('notification device registration', () => {
  it('creates a stable web device id once and reuses the stored value', () => {
    const storage = fakeStorage()
    const first = getOrCreateDeviceId(storage)
    const second = getOrCreateDeviceId(storage)

    expect(first).toMatch(/^web-/)
    expect(first).not.toContain(':')
    expect(second).toBe(first)
    expect(storage.getItem(WEB_DEVICE_ID_KEY)).toBe(first)
  })

  it('attaches via POST with the expected payload and auth header', async () => {
    const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-test-device-1' })

    const result = await attachCurrentDevice({
      token: 'synthetic-unit-token',
      storage,
      fetchImpl: fetchImpl as unknown as typeof fetch,
    })

    expect(result).toBe(true)
    expect(fetchImpl).toHaveBeenCalledTimes(1)
    const [url, init] = fetchImpl.mock.calls[0]!
    expect(url).toBe('/api/v4/users/sessions/device')
    expect(init).toMatchObject({
      method: 'POST',
      headers: {
        Authorization: 'Bearer synthetic-unit-token',
        'Content-Type': 'application/json',
      },
    })
    expect(JSON.parse(init.body as string)).toEqual({
      device_id: 'web-test-device-1',
      platform: 'web',
    })
    expect(init.body as string).not.toContain('synthetic-unit-token')
  })

  it('detaches via DELETE with the device id body', async () => {
    const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-test-device-2' })

    const result = await detachCurrentDevice({
      token: 'synthetic-unit-token',
      storage,
      fetchImpl: fetchImpl as unknown as typeof fetch,
    })

    expect(result).toBe(true)
    const [url, init] = fetchImpl.mock.calls[0]!
    expect(url).toBe('/api/v4/users/sessions/device')
    expect(init.method).toBe('DELETE')
    expect(JSON.parse(init.body as string)).toEqual({ device_id: 'web-test-device-2' })
  })

  it('does not call the API to detach when no device id is stored', async () => {
    const fetchImpl = vi.fn()
    const result = await detachCurrentDevice({
      token: 'synthetic-unit-token',
      storage: fakeStorage(),
      fetchImpl: fetchImpl as unknown as typeof fetch,
    })

    expect(result).toBe(false)
    expect(fetchImpl).not.toHaveBeenCalled()
  })

  it('swallows HTTP and network errors without logging identifiers or tokens', async () => {
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {})
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-private-device' })
    const token = 'synthetic-unit-token'
    const httpFetch = vi.fn().mockResolvedValue(fakeResponse(false, 503))
    const networkFetch = vi.fn().mockRejectedValue(new TypeError('network down'))

    await expect(
      attachCurrentDevice({ token, storage, fetchImpl: httpFetch as unknown as typeof fetch })
    ).resolves.toBe(false)
    await expect(
      detachCurrentDevice({ token, storage, fetchImpl: networkFetch as unknown as typeof fetch })
    ).resolves.toBe(false)

    expect(warn).toHaveBeenCalledTimes(2)
    const logged = JSON.stringify(warn.mock.calls)
    expect(logged).not.toContain('web-private-device')
    expect(logged).not.toContain(token)
    expect(warn.mock.calls[0]![1]).toEqual({ action: 'register', status: 503 })
    expect(warn.mock.calls[1]![1]).toEqual({ action: 'detach', errorName: 'TypeError' })
  })

  it('bounds slow device requests and aborts them safely', async () => {
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {})
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-timeout-device' })
    let signal: AbortSignal | undefined
    const fetchImpl = vi.fn((_url: string, init?: RequestInit) => {
      signal = init?.signal ?? undefined
      return new Promise<Response>(() => {})
    })
    const options = {
      token: 'synthetic-unit-token',
      storage,
      fetchImpl: fetchImpl as unknown as typeof fetch,
      timeoutMs: 5,
    }

    await expect(detachCurrentDevice(options)).resolves.toBe(false)
    expect(signal?.aborted).toBe(true)

    vi.stubGlobal('AbortController', undefined)
    await expect(detachCurrentDevice(options)).resolves.toBe(false)
    expect(warn).toHaveBeenCalledWith('Device registration failed', {
      action: 'detach',
      errorName: 'Error',
    })
  })

  it('syncs attach/detach from preferences and permission state', async () => {
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-test-device-3' })
    const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
    const options = {
      token: 'synthetic-unit-token',
      storage,
      fetchImpl: fetchImpl as unknown as typeof fetch,
    }

    await expect(
      syncCurrentDevice({
        ...options,
        permission: 'granted',
        preferences: { notify_desktop: 'mentions', notify_push: 'none' },
      })
    ).resolves.toBe(true)
    expect(fetchImpl.mock.calls[0]![1].method).toBe('POST')

    await expect(
      syncCurrentDevice({
        ...options,
        permission: 'granted',
        preferences: { notify_desktop: 'none', notify_push: 'none' },
      })
    ).resolves.toBe(true)
    expect(fetchImpl.mock.calls[1]![1].method).toBe('DELETE')

    await expect(
      syncCurrentDevice({
        ...options,
        permission: 'denied',
        preferences: { notify_desktop: 'all', notify_push: 'all' },
      })
    ).resolves.toBe(true)
    expect(fetchImpl.mock.calls[2]![1].method).toBe('DELETE')

    await expect(
      syncCurrentDevice({ ...options, permission: 'granted', preferences: null })
    ).resolves.toBe(false)
    expect(fetchImpl).toHaveBeenCalledTimes(3)
  })

  it('treats delivery as enabled unless both desktop and push are none', () => {
    expect(isNotificationDeliveryEnabled(null)).toBe(false)
    expect(isNotificationDeliveryEnabled({})).toBe(true)
    expect(isNotificationDeliveryEnabled({ notify_desktop: 'none', notify_push: 'all' })).toBe(true)
    expect(isNotificationDeliveryEnabled({ notify_desktop: 'none', notify_push: 'none' })).toBe(
      false
    )
  })
})

describe('notification deep links', () => {
  it('builds and resolves channel plus exact post routes without /notifications/ack', () => {
    const url = buildNotificationTargetUrl({ channelId: 'channel-1', postId: 'post-1' })
    expect(url).toBe('/channels/channel-1?post=post-1')
    expect(url).not.toContain('/notifications/ack')
    expect(buildNotificationTargetUrl({ channelId: 'channel-1' })).toBe('/channels/channel-1')

    expect(resolveNotificationTarget(url)).toEqual({ channelId: 'channel-1', postId: 'post-1' })
    expect(resolveNotificationTarget('/?channel=channel-2&post_id=post-2')).toEqual({
      channelId: 'channel-2',
      postId: 'post-2',
    })
    expect(resolveNotificationTarget('/?channel_id=channel-3')).toEqual({ channelId: 'channel-3' })
    expect(resolveNotificationTarget('/channels/channel-4?post=post-4')).toEqual({
      channelId: 'channel-4',
      postId: 'post-4',
    })
    expect(resolveNotificationTarget('/notifications/ack')).toBeNull()
    expect(resolveNotificationTarget('/channels/%20bad?post=post-1')).toBeNull()
    expect(resolveNotificationTarget('/channels/%20bad?channel=channel-5&post=post-5')).toEqual({
      channelId: 'channel-5',
      postId: 'post-5',
    })
  })

  it('stores and consumes a pending target once', () => {
    const storage = fakeStorage()
    storePendingNotificationTarget({ channelId: 'channel-1', postId: 'post-1' }, storage)

    expect(consumePendingNotificationTarget(storage)).toEqual({
      channelId: 'channel-1',
      postId: 'post-1',
    })
    expect(consumePendingNotificationTarget(storage)).toBeNull()
  })

  it('normalizes backend Mattermost-encoded channel and post ids', () => {
    const channel = 'nretnretnfytdyetnretnretnr'
    const post = 'retnretnrjbnfytnretnretnre'
    expect(normalizeNotificationTarget({ channelId: channel, postId: post })).toEqual({
      channelId: '11111111-1111-4111-8111-111111111111',
      postId: '22222222-2222-4222-8222-222222222222',
    })
    expect(normalizeNotificationTarget({ channel_id: channel, post_id: post })).toEqual({
      channelId: '11111111-1111-4111-8111-111111111111',
      postId: '22222222-2222-4222-8222-222222222222',
    })
    expect(resolveNotificationTarget(`/channels/${channel}?post=${post}`)).toEqual({
      channelId: '11111111-1111-4111-8111-111111111111',
      postId: '22222222-2222-4222-8222-222222222222',
    })
    expect(normalizeNotificationTarget({ channelId: 'not valid' })).toBeNull()
  })

  it('ignores malformed pending targets', () => {
    const storage = fakeStorage({ rustchat_pending_notification_target: '{not-json' })
    expect(consumePendingNotificationTarget(storage)).toBeNull()
  })

  it('scrolls, highlights, and focuses the exact post element', async () => {
    document.body.innerHTML = '<div data-message-id="post-1" id="target">hello</div>'
    const target = document.getElementById('target') as HTMLElement
    const scrollIntoView = vi.fn()
    target.scrollIntoView = scrollIntoView

    const focused = await focusDeepLinkPost('post-1', { timeoutMs: 100, pollMs: 5 })

    expect(focused).toBe(true)
    expect(scrollIntoView).toHaveBeenCalledWith({ behavior: 'smooth', block: 'center' })
    expect(target.dataset.deepLinkHighlighted).toBe('true')
    expect(target.classList.contains('ring-brand/20')).toBe(true)
    expect(document.activeElement).toBe(target)
  })

  it('returns false when the post does not appear before the timeout', async () => {
    document.body.innerHTML = '<div data-message-id="other">hello</div>'
    const focused = await focusDeepLinkPost('missing-post', { timeoutMs: 20, pollMs: 5 })
    expect(focused).toBe(false)
  })

  it('wires notification clicks to the target route', () => {
    class FakeNotification {
      static permission = 'granted' as NotificationPermission
      onclick: (() => void) | null = null
      close = vi.fn()
      constructor(
        public title: string,
        public options: NotificationOptions
      ) {}
    }
    const assign = vi.fn()
    const focus = vi.fn()
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('window', { focus, location: { assign } })

    const notification = showDesktopNotification('title', 'body', {
      channelId: 'channel-1',
      postId: 'post-1',
    }) as unknown as FakeNotification

    expect(notification.options).toEqual({ body: 'body', icon: '/favicon.ico' })
    expect(notification.onclick).toBeTypeOf('function')
    notification.onclick?.()
    expect(focus).toHaveBeenCalledTimes(1)
    expect(assign).toHaveBeenCalledWith('/channels/channel-1?post=post-1')
    expect(notification.close).toHaveBeenCalledTimes(1)
  })
})
