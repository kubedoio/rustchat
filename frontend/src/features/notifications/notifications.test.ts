import { afterEach, describe, expect, it, vi } from 'vitest'
import { reactive, ref } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { log } from '@/utils/log'
import * as runtime from './notificationRuntime'
const { PERMISSION_EVENT, WEB_DEVICE_ID_KEY, attachCurrentDevice, detachCurrentDevice } = runtime
const { getOrCreateDeviceId: deviceId, showDesktopNotification, syncCurrentDevice } = runtime
const { isNotificationDeliveryEnabled: deliveryOn } = runtime
const { resolveNotificationTarget: resolveTarget, focusDeepLinkPost: focusPost } = runtime
const { storePendingTarget: storePending, consumePendingTarget: consumePending } = runtime
const { normalizeNotificationTarget: normalizeTarget, takePendingTarget } = runtime
const route = reactive({ fullPath: '/', path: '/' })
const clientPost = vi.fn()
const channelStore = Object.assign(
  { channels: [{ id: 'channel-1', name: 'general' }], currentChannelId: null as string | null },
  { clearChannels: vi.fn(), getChannelById: vi.fn(), addChannel: vi.fn(), selectChannel: vi.fn() }
)
const teamStore = Object.assign(
  { teams: [{ id: 'team-1' }], error: null as string | null },
  { clear: vi.fn(), fetchTeams: vi.fn(), selectTeam: vi.fn() }
)
const messageStore = Object.assign(
  {
    messagesByChannel: {} as Record<string, unknown[]>,
    loading: false,
    error: null as string | null,
  },
  { resetSessionState: vi.fn(), handleNewMessage: vi.fn(), fetchThread: vi.fn() }
)
const uiStore = Object.assign(
  { isSettingsOpen: false, closeVideoCall: vi.fn(), closeRhs: vi.fn() },
  { closeSettings: vi.fn(), closeLhs: vi.fn(), openRhs: vi.fn() }
)
const prefs = { notify_desktop: 'all', notify_push: 'all' }
const preferencesStore = { preferences: prefs, fetchPreferences: vi.fn() }
const configStore = { fetchPublicConfig: vi.fn().mockResolvedValue(undefined), initSync: vi.fn() }
const channelsApi = { get: vi.fn() }
const postsApi = { get: vi.fn(), create: vi.fn() }
const singleTabMock = { useSingleActiveTab: () => ({ isActiveTab: ref(false), takeOver: vi.fn() }) }
const userSummaryMock = { clearUserSummaryCache: vi.fn(), applyUserStatusSnapshot: vi.fn() }
const messageMock = { useMessageStore: () => messageStore, postToMessage: (p: unknown) => p }
const unreadMock = { useUnreadStore: () => ({ clearAllState: vi.fn(), fetchOverview: vi.fn() }) }
const channelPrefsMock = { useChannelPreferencesStore: () => ({ clearState: vi.fn() }) }
const themeMock = { useThemeStore: () => ({ syncFromServer: vi.fn() }) }
const preferencesMock = { usePreferencesStore: () => preferencesStore }
vi.mock('vue-router', () => ({ useRoute: () => route }))
vi.mock('@vueuse/core', () => ({ useSessionStorage: (_k: string, v: string) => ref(v) }))
vi.mock('@/composables/useSingleActiveTab', () => singleTabMock)
vi.mock('@/composables/useUserSummary', () => userSummaryMock)
vi.mock('@/features/permissions/capabilities', () => ({ clearChannelPermissionCache: vi.fn() }))
vi.mock('@/features/presence', () => ({ usePresenceStore: () => ({ clear: vi.fn() }) }))
vi.mock('@/features/messages/stores/messageStore', () => messageMock)
vi.mock('@/features/channels/stores/channelStore', () => ({ useChannelStore: () => channelStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => unreadMock)
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelPreferencesStore', () => channelPrefsMock)
vi.mock('@/features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('@/features/calls', () => ({ useCallsStore: () => ({ resetSessionState: vi.fn() }) }))
vi.mock('@/features/theme/stores/themeStore', () => themeMock)
vi.mock('@/features/preferences/stores/preferencesStore', () => preferencesMock)
vi.mock('@/features/config', () => ({ useConfigStore: () => configStore }))
vi.mock('@/api/channels', () => ({ channelsApi }))
vi.mock('@/api/posts', () => ({ postsApi }))
vi.mock('@/api/client', () => ({ default: { post: clientPost, get: vi.fn(), put: vi.fn() } }))
const UUID_RE = /^web-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i
const link = { channelId: 'channel-1', postId: 'post-1' }
function fakeStorage(initial: Record<string, string> = {}): Storage {
  const data = new Map(Object.entries(initial))
  return {
    length: data.size,
    clear: () => data.clear(),
    getItem: key => data.get(key) ?? null,
    key: index => Array.from(data.keys())[index] ?? null,
    removeItem: key => void data.delete(key),
    setItem: (key, value) => void data.set(key, String(value)),
  }
}
const fakeResponse = (ok = true, status = 200) => ({ ok, status }) as Response
function deviceOpts(fetchImpl: unknown, storage = fakeStorage(), timeoutMs?: number) {
  const options = { token: 'synthetic-unit-token', storage, fetchImpl: fetchImpl as typeof fetch }
  return timeoutMs === undefined ? options : { ...options, timeoutMs }
}
async function mountApp() {
  const { default: App } = await import('@/App.vue')
  return shallowMount(App, { global: { stubs: { RouterView: true } } })
}
async function signIn(token = 'synthetic-app-token') {
  const { useAuthStore } = await import('@/features/auth/stores/authStore')
  setActivePinia(createPinia())
  const store = useAuthStore()
  store.token = token
  store.user = { id: 'user-1', username: 'alice' } as never
  return store
}
class FakeNotification {
  static permission: NotificationPermission = 'granted'
  static requestPermission = vi.fn(async () => 'granted' as NotificationPermission)
  static instances: FakeNotification[] = []
  onclick: (() => void) | null = null
  close = vi.fn()
  constructor(
    public title: string,
    public options?: NotificationOptions
  ) {
    FakeNotification.instances.push(this)
  }
}
class FakeSocket {
  static OPEN = 1
  static instances: FakeSocket[] = []
  onmessage: ((e: { data: string }) => void) | null = null
  constructor() {
    FakeSocket.instances.push(this)
  }
  close() {}
}
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.clearAllMocks()
  localStorage.clear()
  sessionStorage.clear()
  document.body.innerHTML = ''
  route.fullPath = route.path = '/'
  Reflect.deleteProperty(navigator, 'permissions')
  channelsApi.get.mockReset()
  postsApi.get.mockReset()
  channelStore.getChannelById.mockReset()
  messageStore.messagesByChannel = {}
  messageStore.loading = false
  messageStore.error = null
  teamStore.teams = [{ id: 'team-1' }]
  teamStore.error = null
  FakeNotification.permission = 'granted'
  FakeNotification.instances = []
  FakeSocket.instances = []
})
describe('notification device registration', () => {
  it('creates a stable v4 web device id once and reuses the stored value', () => {
    vi.stubGlobal('crypto', { randomUUID: () => '11111111-2222-4333-8444-555555555555' })
    const storage = fakeStorage()
    const first = deviceId(storage)
    expect(first).toBe('web-11111111-2222-4333-8444-555555555555')
    expect(first).toMatch(UUID_RE)
    expect(first).not.toContain(':')
    expect(deviceId(storage)).toBe(first)
    expect(storage.getItem(WEB_DEVICE_ID_KEY)).toBe(first)
  })
  it('builds a v4 UUID fallback from getRandomValues or Math.random', () => {
    const bytes = Uint8Array.from({ length: 16 }, (_, i) => i)
    vi.stubGlobal('crypto', { getRandomValues: (b: Uint8Array) => b.set(bytes) })
    const storage = fakeStorage()
    const id = deviceId(storage)
    expect(id).toBe('web-00010203-0405-4607-8809-0a0b0c0d0e0f')
    expect(id).toMatch(UUID_RE)
    expect(deviceId(storage)).toBe(id)
    vi.stubGlobal('crypto', {})
    vi.spyOn(Math, 'random').mockReturnValue(0.5)
    const fallback = deviceId(fakeStorage())
    expect(fallback).toMatch(UUID_RE)
    expect(fallback).toBe('web-80808080-8080-4080-8080-808080808080')
  })
  it('attaches via POST with the expected payload and auth header', async () => {
    const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-test-device-1' })
    const result = await attachCurrentDevice(deviceOpts(fetchImpl, storage))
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
    const result = await detachCurrentDevice(deviceOpts(fetchImpl, storage))
    expect(result).toBe(true)
    const [url, init] = fetchImpl.mock.calls[0]!
    expect(url).toBe('/api/v4/users/sessions/device')
    expect(init.method).toBe('DELETE')
    expect(init.keepalive).toBe(true)
    expect(JSON.parse(init.body as string)).toEqual({ device_id: 'web-test-device-2' })
  })
  it('does not call the API to detach when no device id is stored', async () => {
    const fetchImpl = vi.fn()
    const result = await detachCurrentDevice(deviceOpts(fetchImpl))
    expect(result).toBe(false)
    expect(fetchImpl).not.toHaveBeenCalled()
  })
  it('swallows HTTP and network errors without logging identifiers or tokens', async () => {
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {})
    const storage = fakeStorage({ [WEB_DEVICE_ID_KEY]: 'web-private-device' })
    const httpFetch = vi.fn().mockResolvedValue(fakeResponse(false, 503))
    const networkFetch = vi.fn().mockRejectedValue(new TypeError('network down'))
    await expect(attachCurrentDevice(deviceOpts(httpFetch, storage))).resolves.toBe(false)
    await expect(detachCurrentDevice(deviceOpts(networkFetch, storage))).resolves.toBe(false)
    expect(warn).toHaveBeenCalledTimes(2)
    const logged = JSON.stringify(warn.mock.calls)
    expect(logged).not.toContain('web-private-device')
    expect(logged).not.toContain('synthetic-unit-token')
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
    const options = deviceOpts(fetchImpl, storage, 5)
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
    const options = deviceOpts(fetchImpl, storage)
    const cases = [
      ['granted', { notify_desktop: 'mentions', notify_push: 'none' }, 'POST'],
      ['granted', { notify_desktop: 'none', notify_push: 'none' }, 'DELETE'],
      ['denied', { notify_desktop: 'all', notify_push: 'all' }, 'DELETE'],
    ] as const
    for (const [permission, preferences, method] of cases) {
      const before = fetchImpl.mock.calls.length
      await expect(syncCurrentDevice({ ...options, permission, preferences })).resolves.toBe(true)
      expect(fetchImpl.mock.calls[before]![1].method).toBe(method)
    }
    await expect(
      syncCurrentDevice({ ...options, permission: 'granted', preferences: null })
    ).resolves.toBe(false)
    expect(fetchImpl).toHaveBeenCalledTimes(3)
  })
  it('treats delivery as enabled unless both desktop and push are none', () => {
    expect(deliveryOn(null)).toBe(false)
    expect(deliveryOn({})).toBe(true)
    expect(deliveryOn({ notify_desktop: 'none', notify_push: 'all' })).toBe(true)
    expect(deliveryOn({ notify_desktop: 'none', notify_push: 'none' })).toBe(false)
  })
})
describe('notification deep links', () => {
  it('builds and resolves channel plus exact post routes without /notifications/ack', () => {
    const url = runtime.buildNotificationTargetUrl(link)
    expect(url).toBe('/channels/channel-1?post=post-1')
    expect(url).not.toContain('/notifications/ack')
    expect(runtime.buildNotificationTargetUrl({ channelId: 'channel-1' })).toBe(
      '/channels/channel-1'
    )
    expect(resolveTarget(url)).toEqual(link)
    const cases: [string, unknown][] = [
      ['/?channel=channel-2&post_id=post-2', { channelId: 'channel-2', postId: 'post-2' }],
      ['/?channel_id=channel-3', { channelId: 'channel-3' }],
      ['/channels/channel-4?post=post-4', { channelId: 'channel-4', postId: 'post-4' }],
      [
        '/channels/%20bad?channel=channel-5&post=post-5',
        { channelId: 'channel-5', postId: 'post-5' },
      ],
      ['/notifications/ack', null],
      ['/channels/%20bad?post=post-1', null],
    ]
    for (const [path, expected] of cases) expect(resolveTarget(path)).toEqual(expected)
  })
  it('stores and consumes a pending target once and rejects malformed targets', () => {
    const storage = fakeStorage()
    storePending(link, storage)
    expect(consumePending(storage)).toEqual(link)
    expect(consumePending(storage)).toBeNull()
    const malformed = fakeStorage({ rustchat_pending_notification_target: '{not-json' })
    expect(consumePending(malformed)).toBeNull()
  })
  it('leaves the pending target stored during unauthenticated navigation', () => {
    const storage = fakeStorage()
    storePending(link, storage)
    expect(takePendingTarget(false, storage)).toBeNull()
    expect(consumePending(storage)).toEqual(link)
  })
  it('retains a restored pending target across login and clears it after success', () => {
    const storage = fakeStorage()
    storePending(link, storage)
    expect(takePendingTarget(false, storage)).toBeNull()
    expect(takePendingTarget(true, storage)).toEqual(link)
    storePending(link, storage)
    expect(takePendingTarget(true, storage)).toEqual(link)
    expect(takePendingTarget(true, storage)).toBeNull()
  })
  it('dispatches a permission event when WS auto-request grants permission', async () => {
    FakeNotification.permission = 'default'
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('WebSocket', FakeSocket)
    const permission = vi.fn()
    window.addEventListener(PERMISSION_EVENT, permission)
    try {
      const store = await signIn('synthetic-ws-token')
      const { useWebSocket } = await import('@/composables/useWebSocket')
      useWebSocket().connect()
      const payload =
        '{"type":"event","event":"posted","channel_id":"channel-1","data":{"post":{"id":"post-1","channel_id":"channel-1","user_id":"user-2","username":"bob","message":"hello"}}}'
      FakeSocket.instances[0]!.onmessage?.({ data: payload })
      await vi.waitFor(() => expect(FakeNotification.instances).toHaveLength(1))
      expect(FakeNotification.requestPermission).toHaveBeenCalledTimes(1)
      expect(FakeNotification.instances[0]!.title).toBe('#general - bob')
      expect(permission).toHaveBeenCalledTimes(1)
      expect(store.isAuthenticated).toBe(true)
    } finally {
      window.removeEventListener(PERMISSION_EVENT, permission)
    }
  })
  it('normalizes backend Mattermost-encoded channel and post ids', () => {
    const channel = 'nretnretnfytdyetnretnretnr'
    const post = 'retnretnrjbnfytnretnretnre'
    const normalized = {
      channelId: '11111111-1111-4111-8111-111111111111',
      postId: '22222222-2222-4222-8222-222222222222',
    }
    expect(normalizeTarget({ channelId: channel, postId: post })).toEqual(normalized)
    expect(normalizeTarget({ channel_id: channel, post_id: post })).toEqual(normalized)
    expect(resolveTarget(`/channels/${channel}?post=${post}`)).toEqual(normalized)
    expect(normalizeTarget({ channelId: 'not valid' })).toBeNull()
  })
  it('scrolls, highlights, and focuses the exact post element', async () => {
    document.body.innerHTML = '<div data-message-id="post-1" id="target">hello</div>'
    const el = document.getElementById('target') as HTMLElement
    const scrollIntoView = vi.fn()
    el.scrollIntoView = scrollIntoView
    const focused = await focusPost('post-1', { timeoutMs: 100, pollMs: 5 })
    expect(focused).toBe(true)
    expect(scrollIntoView).toHaveBeenCalledWith({ behavior: 'smooth', block: 'center' })
    expect(el.dataset.deepLinkHighlighted).toBe('true')
    expect(el.classList.contains('ring-brand/20')).toBe(true)
    expect(document.activeElement).toBe(el)
  })
  it('returns false when the post does not appear before the timeout', async () => {
    document.body.innerHTML = '<div data-message-id="other">hello</div>'
    expect(await focusPost('missing-post', { timeoutMs: 20, pollMs: 5 })).toBe(false)
  })
  it('retries focusing until the post element appears', async () => {
    vi.useFakeTimers()
    const pending = focusPost('late-post', { timeoutMs: 100, pollMs: 10 })
    await vi.advanceTimersByTimeAsync(20)
    document.body.innerHTML = '<div data-message-id="late-post">late</div>'
    await vi.advanceTimersByTimeAsync(10)
    await expect(pending).resolves.toBe(true)
    expect(
      document.querySelector('[data-message-id="late-post"]')?.dataset.deepLinkHighlighted
    ).toBe('true')
  })
  it('wires notification clicks to the target route', () => {
    const assign = vi.fn()
    const focus = vi.fn()
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('window', { focus, location: { assign } })
    const notification = showDesktopNotification(
      'title',
      'body',
      link
    ) as unknown as FakeNotification
    expect(notification.options).toEqual({ body: 'body', icon: '/favicon.ico' })
    expect(notification.onclick).toBeTypeOf('function')
    notification.onclick?.()
    expect(focus).toHaveBeenCalledTimes(1)
    expect(assign).toHaveBeenCalledWith('/channels/channel-1?post=post-1')
    expect(notification.close).toHaveBeenCalledTimes(1)
  })
})
describe('App notification lifecycle', () => {
  it('clears PermissionStatus.onchange on unmount and ignores late query resolution', async () => {
    let resolveStatus!: (status: PermissionStatus) => void
    const query = vi.fn(() => new Promise<PermissionStatus>(resolve => (resolveStatus = resolve)))
    Object.defineProperty(navigator, 'permissions', { configurable: true, value: { query } })
    setActivePinia(createPinia())
    const wrapper = await mountApp()
    await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(1))
    const status = { onchange: null } as unknown as PermissionStatus
    resolveStatus(status)
    await vi.waitFor(() => expect(status.onchange).toBeTypeOf('function'))
    wrapper.unmount()
    expect(status.onchange).toBeNull()
    let resolveLate!: (status: PermissionStatus) => void
    query.mockImplementationOnce(() => new Promise(resolve => (resolveLate = resolve)))
    const late = await mountApp()
    await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(2))
    late.unmount()
    const lateStatus = { onchange: null } as unknown as PermissionStatus
    resolveLate(lateStatus)
    await flushPromises()
    expect(lateStatus.onchange).toBeNull()
  })
  it('keeps a failed deep link pending and resolves it on focus retry', async () => {
    await signIn()
    route.fullPath = route.path = '/channels/channel-1'
    channelsApi.get.mockRejectedValue(new Error('offline'))
    const wrapper = await mountApp()
    const key = 'rustchat_pending_notification_target'
    await vi.waitFor(() =>
      expect(sessionStorage.getItem(key)).toBe(JSON.stringify({ channelId: 'channel-1' }))
    )
    expect(channelStore.selectChannel).not.toHaveBeenCalled()
    channelsApi.get.mockResolvedValueOnce({ data: { id: 'channel-1', team_id: 'team-1' } })
    window.dispatchEvent(new Event('focus'))
    await vi.waitFor(() => expect(channelStore.selectChannel).toHaveBeenCalledWith('channel-1'))
    expect(sessionStorage.getItem(key)).toBeNull()
    wrapper.unmount()
  })
  it('fetches an older thread reply, opens its root thread, and focuses it', async () => {
    await signIn()
    route.fullPath = route.path = '/channels/channel-1?post=reply-1'
    channelStore.getChannelById.mockReturnValue({ id: 'channel-1', team_id: 'team-1' })
    messageStore.messagesByChannel = {
      'channel-1': Array.from({ length: 50 }, (_, i) => ({ id: `latest-${i}` })),
    }
    const root = { id: 'root-1', channel_id: 'channel-1' }
    const reply = { id: 'reply-1', channel_id: 'channel-1', root_post_id: 'root-1' }
    postsApi.get.mockImplementation(async id => ({ data: id === 'reply-1' ? reply : root }))
    document.body.innerHTML = '<div data-message-id="reply-1">reply</div>'
    const wrapper = await mountApp()
    await vi.waitFor(() => expect(uiStore.openRhs).toHaveBeenCalledWith('thread', 'root-1'))
    expect(postsApi.get).toHaveBeenCalledWith('reply-1')
    expect(postsApi.get).toHaveBeenCalledWith('root-1')
    expect(messageStore.handleNewMessage).toHaveBeenCalledWith(root)
    expect(messageStore.fetchThread).toHaveBeenCalledWith('root-1')
    await vi.waitFor(() =>
      expect(
        document.querySelector('[data-message-id="reply-1"]')?.dataset.deepLinkHighlighted
      ).toBe('true')
    )
    wrapper.unmount()
  })
})
describe('logout device detachment', () => {
  it('awaits keepalive detach before revoking the session', async () => {
    setActivePinia(createPinia())
    const replace = vi.fn()
    const order: string[] = []
    let releaseDetach!: (value: Response) => void
    const fetchImpl = vi.fn((_url: string, init?: RequestInit) => {
      order.push('detach')
      expect(init?.keepalive).toBe(true)
      return new Promise<Response>(resolve => (releaseDetach = resolve))
    })
    vi.stubGlobal('fetch', fetchImpl)
    vi.stubGlobal('window', { location: { pathname: '/', replace } })
    localStorage.setItem(WEB_DEVICE_ID_KEY, 'web-logout-device')
    clientPost.mockReset()
    clientPost.mockImplementation(() => {
      order.push('revoke')
      return Promise.resolve({ data: { status: 'OK' } })
    })
    const { useAuthStore } = await import('@/features/auth/stores/authStore')
    const store = useAuthStore()
    store.token = 'synthetic-logout-token'
    const loggingOut = store.logout()
    await Promise.resolve()
    expect(order).toEqual(['detach'])
    expect(clientPost).not.toHaveBeenCalled()
    releaseDetach(fakeResponse())
    await loggingOut
    expect(order).toEqual(['detach', 'revoke'])
    expect(clientPost).toHaveBeenCalledWith('/auth/logout')
    expect(store.token).toBe('')
    expect(replace).toHaveBeenCalledWith('/login')
  })
  it('clears local state and redirects when detach is rejected', async () => {
    setActivePinia(createPinia())
    vi.spyOn(log, 'warn').mockImplementation(() => {})
    const replace = vi.fn()
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('network down')))
    vi.stubGlobal('window', { location: { pathname: '/', replace } })
    localStorage.setItem(WEB_DEVICE_ID_KEY, 'web-expired-device')
    clientPost.mockReset()
    const { useAuthStore } = await import('@/features/auth/stores/authStore')
    const store = useAuthStore()
    store.token = 'synthetic-expired-token'
    store.user = { id: 'user-1', username: 'alice' } as never
    await store.logout('expired')
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(clientPost).not.toHaveBeenCalled()
    expect(replace).toHaveBeenCalledWith('/login')
  })
})
