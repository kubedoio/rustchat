import { afterEach, describe, expect, it, vi } from 'vitest'
import { nextTick, reactive, ref } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { log } from '@/utils/log'
import * as rt from './notificationRuntime'
const pendingKey = 'rustchat_pending_notification_target'
const route = reactive({ fullPath: '/', path: '/', query: {} as Record<string, string> })
const replace = vi.fn(),
  postClient = vi.fn()
type M = ReturnType<typeof vi.fn>
const eq = (a: unknown, b: unknown) => expect(a).toEqual(b)
const calls = (f: M) => f.mock.calls.length
const auto = <T extends object>(s: T) =>
  new Proxy(s, {
    get: (t, k) => (k in t ? Reflect.get(t, k) : (Reflect.set(t, k, vi.fn()), Reflect.get(t, k))),
  }) as T & Record<string, M>
const channel = reactive({
  channels: [{ id: 'channel-1', name: 'general' }],
  currentChannelId: null as string | null,
  loading: false,
  getChannelById: vi.fn(),
  addChannel: vi.fn(),
  selectChannel: vi.fn(),
  clearChannels: vi.fn(),
})
const team = auto({ teams: [{ id: 'team-1' }], error: null as string | null })
type Msg = { id: string; timestamp?: string }
const msg = auto({
  messagesByChannel: {} as Record<string, Msg[]>,
  loading: false,
  error: null as string | null,
})
const ui = auto({})
const allPrefs = { notify_desktop: 'all', notify_push: 'all' }
const prefs = reactive({ preferences: allPrefs, fetchPreferences: vi.fn() })
const config = { fetchPublicConfig: vi.fn().mockResolvedValue(undefined), initSync: vi.fn() }
const cApi = { get: vi.fn() },
  pApi = { get: vi.fn(), create: vi.fn() }
const tab = { useSingleActiveTab: () => ({ isActiveTab: ref(false), takeOver: vi.fn() }) }
const summary = { clearUserSummaryCache: vi.fn(), applyUserStatusSnapshot: vi.fn() }
const message = { useMessageStore: () => msg, postToMessage: (p: unknown) => p }
const unread = { useUnreadStore: () => ({ clearAllState: vi.fn(), fetchOverview: vi.fn() }) }
const channelPrefs = { useChannelPreferencesStore: () => ({ clearState: vi.fn() }) }
const theme = { useThemeStore: () => ({ syncFromServer: vi.fn() }) }
const preferences = { usePreferencesStore: () => prefs }
vi.mock('vue-router', () => ({ useRoute: () => route, useRouter: () => ({ replace }) }))
vi.mock('@vueuse/core', () => ({ useSessionStorage: (_k: string, v: string) => ref(v) }))
vi.mock('@/composables/useSingleActiveTab', () => tab)
vi.mock('@/composables/useUserSummary', () => summary)
vi.mock('@/features/permissions/capabilities', () => ({ clearChannelPermissionCache: vi.fn() }))
vi.mock('@/features/presence', () => ({ usePresenceStore: () => ({ clear: vi.fn() }) }))
vi.mock('@/features/messages/stores/messageStore', () => message)
vi.mock('@/features/channels/stores/channelStore', () => ({ useChannelStore: () => channel }))
vi.mock('@/features/unreads/stores/unreadStore', () => unread)
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => team }))
vi.mock('@/features/channels/stores/channelPreferencesStore', () => channelPrefs)
vi.mock('@/features/ui/stores/uiStore', () => ({ useUIStore: () => ui }))
vi.mock('@/features/calls', () => ({ useCallsStore: () => ({ resetSessionState: vi.fn() }) }))
vi.mock('@/features/theme/stores/themeStore', () => theme)
vi.mock('@/features/preferences/stores/preferencesStore', () => preferences)
vi.mock('@/features/config', () => ({ useConfigStore: () => config }))
vi.mock('@/api/channels', () => ({ channelsApi: cApi }))
vi.mock('@/api/posts', () => ({ postsApi: pApi }))
vi.mock('@/api/client', () => ({ default: { post: postClient, get: vi.fn(), put: vi.fn() } }))
const link = { channelId: 'channel-1', postId: 'post-1' }
const channelLink = { channelId: 'channel-1' }
const wsPayload = (c = 'channel-1', u = 'user-2') =>
  `{"type":"event","event":"posted","channel_id":"${c}","data":{"post":{"id":"post-1","channel_id":"${c}","user_id":"${u}","username":"bob","message":"hello"}}}`
function fakeStorage(initial: Record<string, string> = {}) {
  const d = new Map(Object.entries(initial))
  return {
    getItem: (k: string) => d.get(k) ?? null,
    setItem: (k: string, v: string) => void d.set(k, String(v)),
    removeItem: (k: string) => void d.delete(k),
    clear: () => d.clear(),
  } as unknown as Storage
}
const fakeResponse = (ok = true, status = 200) => ({ ok, status }) as Response
const parseBody = (i?: RequestInit) => JSON.parse(i?.body as string)
const deviceOpts = (fi: unknown, storage = fakeStorage(), timeoutMs?: number) => {
  const opts = { token: 'synthetic-unit-token', storage, fetchImpl: fi as typeof fetch }
  return timeoutMs === undefined ? opts : { ...opts, timeoutMs }
}
const wrappers: Array<{ unmount: () => void }> = []
async function mountApp() {
  const { default: App } = await import('@/App.vue')
  const w = shallowMount(App, { global: { stubs: { RouterView: true } } })
  wrappers.push(w)
  return w
}
async function signIn(token = 'synthetic-app-token') {
  const useAuthStore = (await import('@/features/auth/stores/authStore')).useAuthStore
  setActivePinia(createPinia())
  return Object.assign(useAuthStore(), {
    token,
    user: { id: 'user-1', username: 'alice' } as never,
  })
}
function setRoute(path: string, query: Record<string, string> = {}) {
  const q = new URLSearchParams(query).toString()
  Object.assign(route, { path, query, fullPath: q ? `${path}?${q}` : path })
}
const channelTarget = () => ({ id: 'channel-1', name: 'general', team_id: 'team-1' })
function mockChannel() {
  const target = channelTarget()
  channel.getChannelById.mockReturnValue(target)
  return target
}
const postEl = (id: string) => document.querySelector<HTMLElement>(`[data-message-id="${id}"]`)
const highlighted = (id: string) => postEl(id)?.dataset.deepLinkHighlighted === 'true'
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
const reset = (t: object) => Object.values(t).forEach(v => vi.isMockFunction(v) && v.mockReset())
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.clearAllMocks()
  for (const s of [localStorage, sessionStorage]) s.clear()
  document.body.innerHTML = ''
  setRoute('/')
  Reflect.deleteProperty(navigator, 'permissions')
  window.history.replaceState(null, '', '/')
  for (const t of [channel, team, msg, ui, prefs, cApi, pApi]) reset(t)
  replace.mockReset().mockResolvedValue(undefined)
  postClient.mockReset()
  Object.assign(channel, { currentChannelId: null, loading: false })
  Object.assign(msg, { messagesByChannel: {}, loading: false, error: null })
  prefs.preferences = allPrefs
  wrappers.splice(0).forEach(w => w.unmount())
  Object.assign(FakeNotification, { permission: 'granted', instances: [] })
  FakeSocket.instances = []
})
describe('notification device registration', () => {
  it('creates and reuses v4 web device ids with crypto and random fallbacks', () => {
    vi.stubGlobal('crypto', { randomUUID: () => '11111111-2222-4333-8444-555555555555' })
    const s = fakeStorage(),
      id = rt.getOrCreateDeviceId(s)
    eq(id, 'web-11111111-2222-4333-8444-555555555555')
    eq(rt.getOrCreateDeviceId(s), id)
    const bytes = Uint8Array.from({ length: 16 }, (_, i) => i)
    vi.stubGlobal('crypto', { getRandomValues: (b: Uint8Array) => b.set(bytes) })
    eq(rt.getOrCreateDeviceId(fakeStorage()), 'web-00010203-0405-4607-8809-0a0b0c0d0e0f')
    vi.stubGlobal('crypto', {})
    vi.spyOn(Math, 'random').mockReturnValue(0.5)
    eq(rt.getOrCreateDeviceId(fakeStorage()), 'web-80808080-8080-4080-8080-808080808080')
  })
  it('attaches via POST and detaches via DELETE with auth and device payloads', async () => {
    const impl = vi.fn().mockResolvedValue(fakeResponse())
    const opts = deviceOpts(impl, fakeStorage({ [rt.WEB_DEVICE_ID_KEY]: 'web-test-device-1' }))
    eq(await rt.attachCurrentDevice(opts), true)
    eq(await rt.detachCurrentDevice(opts), true)
    const [[post, postInit], [, delInit]] = impl.mock.calls
    eq(post, '/api/v4/users/sessions/device')
    eq(postInit?.method, 'POST')
    eq(postInit?.headers?.Authorization, 'Bearer synthetic-unit-token')
    eq((postInit?.headers as Record<string, string>)['Content-Type'], 'application/json')
    eq(parseBody(postInit), { device_id: 'web-test-device-1', platform: 'web' })
    expect(postInit?.body).not.toContain('synthetic-unit-token')
    eq([delInit?.method, delInit?.keepalive], ['DELETE', true])
    eq(parseBody(delInit), { device_id: 'web-test-device-1' })
    const empty = vi.fn()
    eq([await rt.detachCurrentDevice(deviceOpts(empty)), calls(empty)], [false, 0])
  })
  it('swallows HTTP/network errors and aborts bounded slow requests safely', async () => {
    const warn = vi.spyOn(log, 'warn').mockImplementation(() => {})
    const s = fakeStorage({ [rt.WEB_DEVICE_ID_KEY]: 'web-private-device' })
    const http = vi.fn().mockResolvedValue(fakeResponse(false, 503))
    const net = vi.fn().mockRejectedValue(new TypeError('network down'))
    eq(await rt.attachCurrentDevice(deviceOpts(http, s)), false)
    eq(await rt.detachCurrentDevice(deviceOpts(net, s)), false)
    eq(warn.mock.calls[0]![1], { action: 'register', status: 503 })
    eq(warn.mock.calls[1]![1], { action: 'detach', errorName: 'TypeError' })
    expect(JSON.stringify(warn.mock.calls)).not.toMatch(/web-private-device|synthetic-unit-token/)
    let signal: AbortSignal | undefined
    const slow = vi.fn((_u: string, init?: RequestInit) => {
      signal = init?.signal ?? undefined
      return new Promise<Response>(() => {})
    })
    const opts = deviceOpts(slow, s, 5)
    eq(await rt.detachCurrentDevice(opts), false)
    eq(signal?.aborted, true)
    vi.stubGlobal('AbortController', undefined)
    eq(await rt.detachCurrentDevice(opts), false)
  })
  it('syncs attach/detach from preferences and permission state', async () => {
    const f = vi.fn().mockResolvedValue(fakeResponse())
    const o = deviceOpts(f, fakeStorage({ [rt.WEB_DEVICE_ID_KEY]: 'web-test-device-3' }))
    const cases = [
      ['granted', { notify_desktop: 'mentions', notify_push: 'none' }, 'POST'],
      ['granted', { notify_desktop: 'none', notify_push: 'none' }, 'DELETE'],
      ['denied', { notify_desktop: 'all', notify_push: 'all' }, 'DELETE'],
    ] as const
    for (const [permission, preferences, method] of cases) {
      eq(await rt.syncCurrentDevice({ ...o, permission, preferences }), true)
      eq(f.mock.lastCall?.[1].method, method)
    }
    eq(await rt.syncCurrentDevice({ ...o, permission: 'granted', preferences: null }), false)
    eq(calls(f), 3)
    const en = rt.isNotificationDeliveryEnabled
    eq(en({ notify_desktop: 'none', notify_push: 'all' }), true)
    eq(en({ notify_desktop: 'none', notify_push: 'none' }), false)
  })
})
describe('notification deep links', () => {
  it('builds/resolves channel and post routes and normalizes ids', () => {
    const url = rt.buildNotificationTargetUrl(link)
    eq(url, '/channels/channel-1?post=post-1')
    eq(rt.buildNotificationTargetUrl(channelLink), '/channels/channel-1')
    eq(rt.resolveNotificationTarget(url), link)
    const cases: [string, unknown][] = [
      ['/?channel=channel-2&post_id=post-2', { channelId: 'channel-2', postId: 'post-2' }],
      ['/?channel_id=channel-3', { channelId: 'channel-3' }],
      ['/channels/%20?channel=c5&post=p5', { channelId: 'c5', postId: 'p5' }],
      ['/notifications/ack', null],
      ['/channels/%20bad?post=post-1', null],
    ]
    for (const [path, expected] of cases) eq(rt.resolveNotificationTarget(path), expected)
    const c = 'nretnretnfytdyetnretnretnr',
      p = 'retnretnrjbnfytnretnretnre'
    const nc = '11111111-1111-4111-8111-111111111111'
    const np = '22222222-2222-4222-8222-222222222222'
    eq(rt.normalizeNotificationTarget({ channelId: c, postId: p }), { channelId: nc, postId: np })
    eq(rt.normalizeNotificationTarget({ channel_id: c, post_id: p }), { channelId: nc, postId: np })
    eq(rt.resolveNotificationTarget(`/channels/${c}?post=${p}`), { channelId: nc, postId: np })
    eq(rt.normalizeNotificationTarget({ channelId: 'not valid' }), null)
  })
  it('stores and consumes a pending target once, preserving it until authenticated', () => {
    const s = fakeStorage()
    rt.storePendingTarget(link, s)
    eq(rt.consumePendingTarget(s), link)
    eq(rt.consumePendingTarget(s), null)
    rt.storePendingTarget(link, s)
    eq(rt.takePendingTarget(false, s), null)
    eq(rt.consumePendingTarget(s), link)
    rt.storePendingTarget(link, s)
    eq(rt.takePendingTarget(true, s), link)
    eq(rt.takePendingTarget(true, s), null)
  })
  it('dispatches permission events on WS auto-request and ignores unsupported Notification', async () => {
    FakeNotification.permission = 'default'
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('WebSocket', FakeSocket)
    const permission = vi.fn()
    window.addEventListener(rt.PERMISSION_EVENT, permission)
    await signIn('synthetic-ws-token')
    const { useWebSocket } = await import('@/composables/useWebSocket')
    useWebSocket().connect()
    FakeSocket.instances[0]!.onmessage?.({ data: wsPayload() })
    await vi.waitFor(() => eq(FakeNotification.instances.length, 1))
    eq(calls(FakeNotification.requestPermission), 1)
    eq(calls(permission), 1)
    window.removeEventListener(rt.PERMISSION_EVENT, permission)
    vi.stubGlobal('Notification', undefined)
    useWebSocket().connect()
    expect(() => FakeSocket.instances[1]!.onmessage?.({ data: wsPayload() })).not.toThrow()
  })
  it('scrolls, highlights, focuses the exact post, and retries until it appears', async () => {
    document.body.innerHTML = '<div data-message-id="post-1" id="target">hello</div>'
    const el = document.getElementById('target')!,
      scroll = vi.fn()
    el.scrollIntoView = scroll
    eq(await rt.focusDeepLinkPost('post-1', { timeoutMs: 100, pollMs: 5 }), true)
    eq(scroll.mock.calls[0]?.[0], { behavior: 'smooth', block: 'center' })
    eq(el.dataset.deepLinkHighlighted, 'true')
    eq(document.activeElement, el)
    document.body.innerHTML = '<div data-message-id="other">hello</div>'
    eq(await rt.focusDeepLinkPost('missing-post', { timeoutMs: 20, pollMs: 5 }), false)
    vi.useFakeTimers()
    const late = rt.focusDeepLinkPost('late-post', { timeoutMs: 100, pollMs: 10 })
    await vi.advanceTimersByTimeAsync(20)
    document.body.innerHTML = '<div data-message-id="late-post">late</div>'
    await vi.advanceTimersByTimeAsync(10)
    eq(await late, true)
    eq(highlighted('late-post'), true)
  })
  it('wires notification clicks to the target route', () => {
    const assign = vi.fn(),
      focus = vi.fn()
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('window', { focus, location: { assign } })
    const n = rt.showDesktopNotification('title', 'body', link) as unknown as FakeNotification
    n.onclick?.()
    eq([calls(focus), calls(n.close)], [1, 1])
    eq(assign.mock.calls[0]?.[0], '/channels/channel-1?post=post-1')
  })
})
describe('App notification lifecycle', () => {
  it('clears PermissionStatus.onchange and ignores late query resolution', async () => {
    const resolvers: Array<(s: PermissionStatus) => void> = []
    const query = vi.fn(() => new Promise<PermissionStatus>(r => resolvers.push(r)))
    Object.defineProperty(navigator, 'permissions', { configurable: true, value: { query } })
    setActivePinia(createPinia())
    const w = await mountApp()
    await vi.waitFor(() => eq(resolvers.length, 1))
    const status = { onchange: null } as unknown as PermissionStatus
    resolvers[0]!(status)
    await vi.waitFor(() => expect(status.onchange).toBeTypeOf('function'))
    w.unmount()
    eq(status.onchange, null)
    const late = await mountApp()
    await vi.waitFor(() => eq(resolvers.length, 2))
    late.unmount()
    const lateStatus = { onchange: null } as unknown as PermissionStatus
    resolvers[1]!(lateStatus)
    await flushPromises()
    eq(lateStatus.onchange, null)
  })
  it('syncs the route when the current channel changes or clears under a channel path', async () => {
    setActivePinia(createPinia())
    setRoute('/channels/channel-old')
    channel.currentChannelId = 'channel-old'
    await mountApp()
    await flushPromises()
    replace.mockClear()
    channel.currentChannelId = 'channel-1'
    await nextTick()
    eq(replace.mock.lastCall?.[0], '/channels/channel-1')
    replace.mockClear()
    setRoute('/channels/channel-1')
    channel.currentChannelId = null
    await nextTick()
    eq(replace.mock.lastCall?.[0], '/')
  })
  it('waits for a delayed sidebar fetch, re-adds the target, and selects it last', async () => {
    await signIn()
    setRoute('/channels/channel-1')
    const events: string[] = []
    mockChannel()
    channel.addChannel.mockImplementation(ch => (events.push(`add:${ch.id}`), ch))
    channel.selectChannel.mockImplementation(
      id => ((channel.currentChannelId = id), events.push(`select:${id}`))
    )
    channel.loading = true
    await mountApp()
    await flushPromises()
    eq(events, [])
    channel.currentChannelId = 'channel-2'
    channel.loading = false
    await vi.waitFor(() => eq(channel.selectChannel.mock.lastCall?.[0], 'channel-1'))
    eq(events.slice(-2), ['add:channel-1', 'select:channel-1'])
  })
  it.each(['channel', 'post', 'logout'] as const)(
    'cancels %s apply and clears pending target',
    async stage => {
      const store = await signIn()
      setRoute('/channels/channel-1', { post: 'post-1' })
      mockChannel()
      msg.messagesByChannel = { 'channel-1': [] }
      const pending = Promise.withResolvers<{ data: Record<string, unknown> }>()
      if (stage === 'post') pApi.get.mockReturnValue(pending.promise)
      else {
        channel.getChannelById.mockReturnValue(undefined)
        cApi.get.mockReturnValue(pending.promise)
      }
      await mountApp()
      await vi.waitFor(() => eq(calls(stage === 'post' ? pApi.get : cApi.get), 1))
      sessionStorage.setItem(pendingKey, JSON.stringify(link))
      const adds = calls(channel.addChannel),
        selects = calls(channel.selectChannel)
      if (stage === 'logout') {
        window.history.replaceState(null, '', '/login')
        await store.logout()
      } else setRoute('/admin')
      await nextTick()
      eq(store.isAuthenticated, stage !== 'logout')
      const data = stage === 'post' ? { id: 'post-1', channel_id: 'channel-1' } : channelTarget()
      pending.resolve({ data })
      await flushPromises()
      eq(sessionStorage.getItem(pendingKey), null)
      eq([calls(channel.addChannel), calls(channel.selectChannel)], [adds, selects])
      eq([calls(msg.handleNewMessage), calls(replace)], [0, 0])
    }
  )
  it('preserves the stored target across login routes and applies it once after login', async () => {
    rt.storePendingTarget(channelLink)
    setRoute('/login')
    setActivePinia(createPinia())
    await mountApp()
    setRoute('/register')
    await nextTick()
    const store = (await import('@/features/auth/stores/authStore')).useAuthStore()
    Object.assign(store, { token: 't', user: { id: 'u-1' } as never })
    await flushPromises()
    eq(sessionStorage.getItem(pendingKey), JSON.stringify(channelLink))
    eq(calls(channel.selectChannel), 0)
    mockChannel()
    setRoute('/')
    await vi.waitFor(() => eq(channel.selectChannel.mock.lastCall?.[0], 'channel-1'))
    await flushPromises()
    eq(calls(channel.selectChannel), 1)
    eq(sessionStorage.getItem(pendingKey), null)
  })
  it('keeps a failed deep link pending and resolves it on focus retry', async () => {
    await signIn()
    setRoute('/channels/channel-1')
    cApi.get.mockRejectedValue(new Error('offline'))
    await mountApp()
    await vi.waitFor(() => eq(sessionStorage.getItem(pendingKey), JSON.stringify(channelLink)))
    cApi.get.mockResolvedValueOnce({ data: channelTarget() })
    window.dispatchEvent(new Event('focus'))
    await vi.waitFor(() => eq(channel.selectChannel.mock.lastCall?.[0], 'channel-1'))
    eq(sessionStorage.getItem(pendingKey), null)
  })
  it('strips the post query after completion and preferences changes do not re-apply it', async () => {
    await signIn()
    setRoute('/channels/channel-1', { post: 'post-1' })
    mockChannel()
    msg.messagesByChannel = { 'channel-1': [] }
    channel.selectChannel.mockImplementation(id => void (channel.currentChannelId = id))
    pApi.get.mockResolvedValue({ data: { id: 'post-1', channel_id: 'channel-1' } })
    document.body.innerHTML = '<div data-message-id="post-1">target</div>'
    replace.mockImplementation(async to => setRoute(to.path, to.query as Record<string, string>))
    await mountApp()
    const targetRoute = { path: '/channels/channel-1', query: {} }
    await vi.waitFor(() => eq(replace.mock.lastCall?.[0], targetRoute))
    await flushPromises()
    eq([route.query.post, calls(channel.selectChannel)], [undefined, 1])
    prefs.preferences = { notify_desktop: 'none', notify_push: 'none' }
    await nextTick()
    await flushPromises()
    eq([calls(channel.selectChannel), calls(pApi.get), calls(replace)], [1, 1, 1])
  })
  it('fetches an older thread reply, opens its root thread, and focuses it', async () => {
    await signIn()
    setRoute('/channels/channel-1', { post: 'reply-1' })
    mockChannel()
    msg.messagesByChannel = {
      'channel-1': Array.from({ length: 50 }, (_, i) => ({ id: `latest-${i}` })),
    }
    const root = { id: 'root-1', channel_id: 'channel-1' }
    const reply = { id: 'reply-1', channel_id: 'channel-1', root_post_id: 'root-1' }
    pApi.get.mockImplementation(async id => ({ data: id === 'reply-1' ? reply : root }))
    document.body.innerHTML = '<div data-message-id="reply-1">reply</div>'
    await mountApp()
    await vi.waitFor(() => eq(ui.openRhs.mock.lastCall, ['thread', 'root-1']))
    eq(pApi.get.mock.calls[0]?.[0], 'reply-1')
    eq(pApi.get.mock.calls[1]?.[0], 'root-1')
    eq(msg.handleNewMessage.mock.lastCall?.[0], root)
    await vi.waitFor(() => eq(highlighted('reply-1'), true))
  })
  it('inserts an older root post chronologically before focusing it', async () => {
    await signIn()
    setRoute('/channels/channel-1', { post: 'old-1' })
    mockChannel()
    msg.messagesByChannel = {
      'channel-1': [
        { id: 'new-2', timestamp: '2024-01-03T00:00:00.000Z' },
        { id: 'new-1', timestamp: '2024-01-02T00:00:00.000Z' },
      ],
    }
    msg.handleNewMessage.mockImplementation(post => {
      const list = (msg.messagesByChannel[post.channel_id] ??= [])
      list.push({ id: post.id, timestamp: post.created_at })
    })
    pApi.get.mockResolvedValue({
      data: { id: 'old-1', channel_id: 'channel-1', created_at: '2024-01-01T00:00:00.000Z' },
    })
    document.body.innerHTML = '<div data-message-id="old-1">old</div>'
    await mountApp()
    await vi.waitFor(() => eq(calls(msg.handleNewMessage), 1))
    const ids = msg.messagesByChannel['channel-1']?.map(m => m.id)
    eq(ids, ['old-1', 'new-1', 'new-2'])
  })
})
describe('logout device detachment', () => {
  it('awaits keepalive detach before revoking and clears state on rejection', async () => {
    const replaceLocation = vi.fn(),
      order: string[] = []
    let releaseDetach!: (value: Response) => void
    vi.stubGlobal(
      'fetch',
      vi.fn((_u: string, init?: RequestInit) => {
        order.push('detach')
        expect(init?.keepalive).toBe(true)
        return new Promise<Response>(resolve => (releaseDetach = resolve))
      })
    )
    vi.stubGlobal('window', { location: { pathname: '/', replace: replaceLocation } })
    localStorage.setItem(rt.WEB_DEVICE_ID_KEY, 'web-logout-device')
    postClient.mockImplementation(async () => {
      order.push('revoke')
    })
    const store = await signIn('synthetic-logout-token')
    const loggingOut = store.logout()
    await vi.waitFor(() => eq(order, ['detach']))
    eq(calls(postClient), 0)
    releaseDetach(fakeResponse())
    await loggingOut
    eq([...order, replaceLocation.mock.lastCall?.[0]], ['detach', 'revoke', '/login'])
    eq(store.token, '')
    vi.spyOn(log, 'warn').mockImplementation(() => {})
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('network down')))
    localStorage.setItem(rt.WEB_DEVICE_ID_KEY, 'web-expired-device')
    const expired = await signIn('synthetic-expired-token')
    await expired.logout('expired')
    eq([expired.token, expired.user, calls(postClient), calls(replaceLocation)], ['', null, 1, 2])
  })
})
