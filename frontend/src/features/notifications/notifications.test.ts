import { afterEach, expect, it, vi } from 'vitest'
import { nextTick, reactive, ref } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { log } from '@/utils/log'
import * as runtime from './notificationRuntime'
const PENDING_KEY = 'rustchat_pending_notification_target'
const UUID_V4_WEB = /^web-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
const route = reactive({ fullPath: '/', path: '/', query: {} as Record<string, string> })
const replace = vi.fn()
const postClient = vi.fn()
const revokeClient = vi.fn()
const channelStore = reactive({
  channels: [{ id: 'channel-1', name: 'general' }],
  currentChannelId: null as string | null,
  loading: false,
  getChannelById: vi.fn(),
  addChannel: vi.fn(),
  selectChannel: vi.fn(),
  clearChannels: vi.fn(),
})
const teamStore = reactive({
  teams: [{ id: 'team-1' }],
  error: null as string | null,
  fetchTeams: vi.fn(),
  selectTeam: vi.fn(),
  clear: vi.fn(),
})
const messageStore = reactive({
  messagesByChannel: {} as Record<string, Array<{ id: string; timestamp?: string }>>,
  loading: false,
  error: null as string | null,
  handleNewMessage: vi.fn(),
  fetchThread: vi.fn(),
  resetSessionState: vi.fn(),
})
const uiStore = reactive<Record<string, ReturnType<typeof vi.fn>>>({ openRhs: vi.fn() })
for (const method of ['closeVideoCall', 'closeRhs', 'closeSettings', 'closeLhs']) {
  uiStore[method] = vi.fn()
}
const allPreferences = { notify_desktop: 'all', notify_push: 'all' }
const preferencesStore = reactive({ preferences: allPreferences, fetchPreferences: vi.fn() })
const configStore = { fetchPublicConfig: vi.fn(), initSync: vi.fn() }
const channelsApi = { get: vi.fn() }
const postsApi = { get: vi.fn(), create: vi.fn() }
const tabModule = { useSingleActiveTab: () => ({ isActiveTab: ref(false), takeOver: vi.fn() }) }
const summaryModule = { clearUserSummaryCache: vi.fn(), applyUserStatusSnapshot: vi.fn() }
const messageModule = { useMessageStore: () => messageStore, postToMessage: (post: object) => post }
const unreadModule = { useUnreadStore: () => ({ clearAllState: vi.fn(), fetchOverview: vi.fn() }) }
const settingsModule = { useChannelPreferencesStore: () => ({ clearState: vi.fn() }) }
const themeModule = { useThemeStore: () => ({ syncFromServer: vi.fn() }) }
const preferencesModule = { usePreferencesStore: () => preferencesStore }
vi.mock('vue-router', () => ({ useRoute: () => route, useRouter: () => ({ replace }) }))
vi.mock('@vueuse/core', () => ({
  useSessionStorage: (_key: string, initialValue: string) => ref(initialValue),
}))
vi.mock('@/composables/useSingleActiveTab', () => tabModule)
vi.mock('@/composables/useUserSummary', () => summaryModule)
vi.mock('@/features/permissions/capabilities', () => ({ clearChannelPermissionCache: vi.fn() }))
vi.mock('@/features/presence', () => ({ usePresenceStore: () => ({ clear: vi.fn() }) }))
vi.mock('@/features/messages/stores/messageStore', () => messageModule)
vi.mock('@/features/channels/stores/channelStore', () => ({ useChannelStore: () => channelStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => unreadModule)
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelPreferencesStore', () => settingsModule)
vi.mock('@/features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('@/features/calls', () => ({ useCallsStore: () => ({ resetSessionState: vi.fn() }) }))
vi.mock('@/features/theme/stores/themeStore', () => themeModule)
vi.mock('@/features/preferences/stores/preferencesStore', () => preferencesModule)
vi.mock('@/features/config', () => ({ useConfigStore: () => configStore }))
vi.mock('@/api/channels', () => ({ channelsApi }))
vi.mock('@/api/posts', () => ({ postsApi }))
vi.mock('@/api/client', () => ({
  default: { post: postClient, get: vi.fn(), put: vi.fn() },
  sessionRevokeApi: { post: revokeClient },
}))
type Payload = { data: Record<string, unknown> }
const link = { channelId: 'channel-1', postId: 'post-1' }
const websocketPayload =
  '{"type":"event","event":"posted","channel_id":"channel-1","data":{"post":{"id":"post-1","channel_id":"channel-1","user_id":"user-2","username":"bob","message":"hello"}}}'
const equal = (actual: unknown, expected: unknown) => expect(actual).toEqual(expected)
const until = (read: () => unknown, expected: unknown) => vi.waitFor(() => equal(read(), expected))
const callCount = (mock: ReturnType<typeof vi.fn>) => mock.mock.calls.length
const lastArg = (mock: ReturnType<typeof vi.fn>) => mock.mock.lastCall?.[0]
const deferred = <T>() => Promise.withResolvers<T>()
const fakeResponse = (ok = true, status = 200) => ({ ok, status }) as Response
const parseBody = (init?: RequestInit) => JSON.parse(init?.body as string)
function fakeStorage(initial: Record<string, string> = {}) {
  const entries = new Map(Object.entries(initial))
  return {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => void entries.set(key, String(value)),
    removeItem: (key: string) => void entries.delete(key),
  } as unknown as Storage
}
const deviceOptions = (fetchImpl: unknown, storage = fakeStorage(), timeoutMs?: number) => {
  const options = { token: 'synthetic-unit-token', storage, fetchImpl: fetchImpl as typeof fetch }
  return timeoutMs === undefined ? options : { ...options, timeoutMs }
}
const wrappers: Array<{ unmount: () => void }> = []
async function mountApp() {
  const { default: App } = await import('@/App.vue')
  wrappers.push(shallowMount(App, { global: { stubs: { RouterView: true } } }))
}
async function signIn(token = 'synthetic-app-token') {
  const { useAuthStore } = await import('@/features/auth/stores/authStore')
  setActivePinia(createPinia())
  return Object.assign(useAuthStore(), { token, user: { id: 'user-1' } as never })
}
function setRoute(path: string, query: Record<string, string> = {}) {
  const search = new URLSearchParams(query).toString()
  Object.assign(route, { path, query, fullPath: search ? `${path}?${search}` : path })
}
const mockChannel = () =>
  channelStore.getChannelById.mockReturnValue({ id: 'channel-1', team_id: 'team-1' })
const findPost = (postId: string) =>
  document.querySelector<HTMLElement>(`[data-message-id="${postId}"]`)
const postHighlighted = (postId: string) => findPost(postId)?.dataset.deepLinkHighlighted === 'true'
async function startPostLink(postId = 'post-1') {
  await signIn()
  setRoute('/channels/channel-1', { post: postId })
  mockChannel()
  messageStore.messagesByChannel = { 'channel-1': [] }
  document.body.innerHTML = `<div data-message-id="${postId}">post</div>`
}
async function stubWindowLocation() {
  const replaceLocation = vi.fn()
  const location = { pathname: '/', replace: replaceLocation }
  vi.stubGlobal('window', { addEventListener: vi.fn(), removeEventListener: vi.fn(), location })
  return replaceLocation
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
  onmessage: ((event: { data: string }) => void) | null = null
  constructor() {
    FakeSocket.instances.push(this)
  }
  close() {}
}
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.resetAllMocks()
  replace.mockResolvedValue(undefined)
  for (const storage of [localStorage, sessionStorage]) storage.clear()
  document.body.innerHTML = ''
  setRoute('/')
  Reflect.deleteProperty(navigator, 'permissions')
  window.history.replaceState(null, '', '/')
  Object.assign(channelStore, { currentChannelId: null, loading: false })
  Object.assign(messageStore, { messagesByChannel: {}, loading: false, error: null })
  preferencesStore.preferences = allPreferences
  wrappers.splice(0).forEach(wrapper => wrapper.unmount())
  Object.assign(FakeNotification, { permission: 'granted', instances: [] })
  FakeSocket.instances = []
})
it('handles blocked storage access and logs out safely', async () => {
  const fail = (): never => JSON.parse('')
  const blocked = { getItem: fail, setItem: fail, removeItem: fail } as unknown as Storage
  expect(() => runtime.storePendingTarget(link, blocked)).not.toThrow()
  equal(runtime.consumePendingTarget(blocked), null)
  expect(() => runtime.getOrCreateDeviceId(blocked)).not.toThrow()
  const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
  const request = runtime.attachCurrentDevice(deviceOptions(fetchImpl, blocked))
  await expect(request).resolves.toBe(true)
  const localDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')!
  const sessionDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage')!
  const blockedGetter = { configurable: true, get: fail }
  Object.defineProperty(globalThis, 'localStorage', blockedGetter)
  Object.defineProperty(globalThis, 'sessionStorage', blockedGetter)
  try {
    expect(() => runtime.storePendingTarget(link)).not.toThrow()
    equal(runtime.consumePendingTarget(), null)
    vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) })
    expect(runtime.getOrCreateDeviceId(fakeStorage())).toMatch(UUID_V4_WEB)
    expect(() => runtime.getOrCreateDeviceId()).not.toThrow()
  } finally {
    Object.defineProperty(globalThis, 'localStorage', localDescriptor)
    Object.defineProperty(globalThis, 'sessionStorage', sessionDescriptor)
    vi.unstubAllGlobals()
  }
  const replaceLocation = await stubWindowLocation()
  const store = await signIn('synthetic-blocked-token')
  for (const method of ['getItem', 'setItem', 'removeItem'] as const) {
    vi.spyOn(Storage.prototype, method).mockImplementation(fail)
  }
  await expect(store.logout()).resolves.toBeUndefined()
  equal([store.token, lastArg(replaceLocation)], ['', '/login'])
})
it('sends auth attach/detach payloads and swallows request failures', async () => {
  const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
  const storage = fakeStorage({ [runtime.WEB_DEVICE_ID_KEY]: 'web-device' })
  const options = deviceOptions(fetchImpl, storage)
  equal(await runtime.attachCurrentDevice(options), true)
  equal(await runtime.detachCurrentDevice(options), true)
  const [[url, postInit], [, deleteInit]] = fetchImpl.mock.calls
  equal([url, postInit?.method], ['/api/v4/users/sessions/device', 'POST'])
  equal(postInit?.headers?.Authorization, 'Bearer synthetic-unit-token')
  equal((postInit?.headers as Record<string, string>)['Content-Type'], 'application/json')
  equal(parseBody(postInit), { device_id: 'web-device', platform: 'web' })
  expect(postInit?.body).not.toContain('synthetic-unit-token')
  equal(deleteInit?.method, 'DELETE')
  equal([deleteInit?.keepalive, parseBody(deleteInit)], [true, { device_id: 'web-device' }])
  const emptyFetch = vi.fn()
  equal(await runtime.detachCurrentDevice(deviceOptions(emptyFetch)), false)
  const warn = vi.spyOn(log, 'warn').mockImplementation(() => {})
  const httpFetch = vi.fn().mockResolvedValue(fakeResponse(false, 503))
  const networkFetch = vi.fn().mockRejectedValue(new TypeError('network down'))
  equal(await runtime.attachCurrentDevice(deviceOptions(httpFetch, storage)), false)
  equal(await runtime.detachCurrentDevice(deviceOptions(networkFetch, storage)), false)
  equal(warn.mock.calls[0]?.[1], { action: 'register', status: 503 })
  equal(warn.mock.calls[1]?.[1], { action: 'detach', errorName: 'TypeError' })
  expect(JSON.stringify(warn.mock.calls)).not.toMatch(/web-device|synthetic-unit-token/)
})
it('syncs prefs and permission with null and empty fallbacks', async () => {
  const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
  const options = deviceOptions(fetchImpl, fakeStorage({ [runtime.WEB_DEVICE_ID_KEY]: 'web-id' }))
  const cases = [
    ['granted', { notify_desktop: 'mentions', notify_push: 'none' }, 'POST'],
    ['granted', { notify_desktop: 'none', notify_push: 'none' }, 'DELETE'],
    ['denied', { notify_desktop: 'all', notify_push: 'all' }, 'DELETE'],
  ] as const
  const outcomes: boolean[] = []
  for (const [permission, preferences, method] of cases) {
    equal(await runtime.syncCurrentDevice({ ...options, permission, preferences }), true)
    outcomes.push(fetchImpl.mock.lastCall?.[1].method === method)
  }
  equal(outcomes, [true, true, true])
  const nullOptions = { ...options, permission: 'granted', preferences: null }
  equal(await runtime.syncCurrentDevice(nullOptions), false)
  equal(callCount(fetchImpl), 3)
  const enabled = runtime.isNotificationDeliveryEnabled
  equal([null, undefined, {}].map(enabled), [false, false, true])
  equal(enabled({ notify_desktop: null, notify_push: null }), true)
  equal(enabled({ notify_desktop: '', notify_push: '' }), true)
  equal(enabled({ notify_desktop: 'none', notify_push: 'all' }), true)
  equal(enabled({ notify_desktop: 'none', notify_push: 'none' }), false)
})
it('serializes syncs, skips superseded requests, and ends with detach', async () => {
  const fetchCalls: string[] = []
  const firstResponse = deferred<Response>()
  const fetchImpl = vi.fn((_url: string, init?: RequestInit) => {
    fetchCalls.push(`${init?.method}:${parseBody(init).device_id}`)
    return init?.method === 'POST' ? firstResponse.promise : Promise.resolve(fakeResponse())
  })
  const options = deviceOptions(fetchImpl, fakeStorage({ [runtime.WEB_DEVICE_ID_KEY]: 'web-sync' }))
  const shared = { ...options, preferences: allPreferences }
  const sync = (permission: string) => runtime.syncCurrentDevice({ ...shared, permission })
  const firstSync = sync('granted')
  await until(() => fetchCalls, ['POST:web-sync'])
  const superseded = sync('denied')
  const finalDetach = runtime.detachCurrentDevice(options)
  firstResponse.resolve(fakeResponse())
  equal([await firstSync, await superseded, await finalDetach], [true, false, true])
  equal(fetchCalls, ['POST:web-sync', 'DELETE:web-sync'])
})
it('builds, resolves, normalizes targets, and validates pending storage', () => {
  const url = runtime.buildNotificationTargetUrl(link)
  equal(url, '/channels/channel-1?post=post-1')
  equal(runtime.buildNotificationTargetUrl({ channelId: 'channel-1' }), '/channels/channel-1')
  equal(runtime.resolveNotificationTarget(url), link)
  const cases: Array<[string, unknown]> = [
    ['/?channel=channel-2&post_id=post-2', { channelId: 'channel-2', postId: 'post-2' }],
    ['/?channel_id=channel-3', { channelId: 'channel-3' }],
    ['/notifications/ack', null],
  ]
  for (const [path, expected] of cases) equal(runtime.resolveNotificationTarget(path), expected)
  const channel = 'nretnretnfytdyetnretnretnr'
  const post = 'retnretnrjbnfytnretnretnre'
  const normalized = {
    channelId: '11111111-1111-4111-8111-111111111111',
    postId: '22222222-2222-4222-8222-222222222222',
  }
  equal(runtime.normalizeNotificationTarget({ channelId: channel, postId: post }), normalized)
  equal(runtime.resolveNotificationTarget(`/channels/${channel}?post=${post}`), normalized)
  const storage = fakeStorage()
  runtime.storePendingTarget(link, storage)
  equal(runtime.consumePendingTarget(storage), link)
  equal(runtime.consumePendingTarget(storage), null)
  runtime.storePendingTarget(link, storage)
  equal(runtime.takePendingTarget(false, storage), null)
  equal(runtime.takePendingTarget(true, storage), link)
  storage.setItem(PENDING_KEY, '{not-json')
  equal(runtime.consumePendingTarget(storage), null)
  equal(storage.getItem(PENDING_KEY), null)
})
it('handles WS permission, unsupported Notification, title/options, and clicks', async () => {
  FakeNotification.permission = 'default'
  FakeNotification.requestPermission.mockResolvedValue('granted')
  vi.stubGlobal('Notification', FakeNotification)
  vi.stubGlobal('WebSocket', FakeSocket)
  const permissionListener = vi.fn()
  window.addEventListener(runtime.PERMISSION_EVENT, permissionListener)
  await signIn('synthetic-ws-token')
  const { useWebSocket } = await import('@/composables/useWebSocket')
  useWebSocket().connect()
  FakeSocket.instances[0]?.onmessage?.({ data: websocketPayload })
  await until(() => callCount(FakeNotification.requestPermission), 1)
  equal(FakeNotification.instances[0]?.title, '#general - bob')
  equal(FakeNotification.instances[0]?.options, { body: 'hello', icon: '/favicon.ico' })
  equal(callCount(permissionListener), 1)
  window.removeEventListener(runtime.PERMISSION_EVENT, permissionListener)
  vi.stubGlobal('Notification', undefined)
  equal(runtime.showDesktopNotification('title', 'body', link), null)
  useWebSocket().connect()
  expect(() => FakeSocket.instances[1]?.onmessage?.({ data: websocketPayload })).not.toThrow()
  const [assign, focus] = [vi.fn(), vi.fn()]
  vi.stubGlobal('Notification', FakeNotification)
  vi.stubGlobal('window', { focus, location: { assign } })
  const notification = runtime.showDesktopNotification('title', 'body', link)
  const fakeNotification = notification as unknown as FakeNotification
  equal(fakeNotification.title, 'title')
  equal(fakeNotification.options, { body: 'body', icon: '/favicon.ico' })
  notification?.onclick?.()
  equal([callCount(focus), callCount(notification!.close)], [1, 1])
  equal(lastArg(assign), '/channels/channel-1?post=post-1')
})
it('scrolls, highlights, focuses, and retries until the post appears', async () => {
  document.body.innerHTML = '<div data-message-id="post-1" id="target">hello</div>'
  const element = document.getElementById('target')!
  const scroll = vi.fn()
  element.scrollIntoView = scroll
  equal(await runtime.focusDeepLinkPost('post-1', { timeoutMs: 100, pollMs: 5 }), true)
  equal(scroll.mock.calls[0]?.[0], { behavior: 'smooth', block: 'center' })
  equal([element.dataset.deepLinkHighlighted, document.activeElement], ['true', element])
  vi.useFakeTimers()
  const pendingFocus = runtime.focusDeepLinkPost('late-post', { timeoutMs: 100, pollMs: 10 })
  await vi.advanceTimersByTimeAsync(20)
  document.body.innerHTML = '<div data-message-id="late-post">late</div>'
  await vi.advanceTimersByTimeAsync(10)
  equal([await pendingFocus, postHighlighted('late-post')], [true, true])
})
it('drains old channel fetches before selecting team, then waits for new fetches', async () => {
  await signIn()
  setRoute('/channels/channel-1')
  mockChannel()
  const events: string[] = []
  const oldFetch = deferred<void>()
  const newFetch = deferred<void>()
  channelStore.addChannel.mockImplementation(channel => void events.push(`add:${channel.id}`))
  channelStore.selectChannel.mockImplementation(channelId => {
    events.push(`select:${channelId}`)
    channelStore.currentChannelId = channelId
  })
  channelStore.loading = true
  void oldFetch.promise.then(() => (channelStore.loading = false))
  teamStore.selectTeam.mockImplementation(teamId => {
    events.push(`team:${teamId}`)
    channelStore.loading = true
    void newFetch.promise.then(() => (channelStore.loading = false))
  })
  await mountApp()
  await flushPromises()
  equal(events, [])
  oldFetch.resolve()
  await until(() => events, ['team:team-1'])
  newFetch.resolve()
  await until(() => channelStore.currentChannelId, 'channel-1')
  equal(events, ['team:team-1', 'add:channel-1', 'select:channel-1'])
})
it('cancels the old target and applies an in-flight route target switch', async () => {
  await startPostLink('p1')
  const firstRequest = deferred<Payload>()
  const secondRequest = deferred<Payload>()
  postsApi.get.mockImplementation(postId =>
    postId === 'p1' ? firstRequest.promise : secondRequest.promise
  )
  document.body.innerHTML = '<div data-message-id="p1"></div><div data-message-id="p2"></div>'
  await mountApp()
  await vi.waitFor(() => expect(postsApi.get).toHaveBeenCalledWith('p1'))
  setRoute('/channels/channel-1', { post: 'p2' })
  await vi.waitFor(() => expect(postsApi.get).toHaveBeenCalledWith('p2'))
  secondRequest.resolve({ data: { id: 'p2', channel_id: 'channel-1' } })
  await until(() => postHighlighted('p2'), true)
  firstRequest.resolve({ data: { id: 'p1', channel_id: 'channel-1' } })
  await flushPromises()
  equal([postHighlighted('p1'), callCount(messageStore.handleNewMessage)], [false, 1])
  equal(lastArg(messageStore.handleNewMessage), { id: 'p2', channel_id: 'channel-1' })
})
it('strips the post query and processes later routes without suppressing navigation', async () => {
  await startPostLink('post-1')
  channelStore.selectChannel.mockImplementation(channelId => {
    channelStore.currentChannelId = channelId
  })
  postsApi.get.mockResolvedValue({ data: { id: 'post-1', channel_id: 'channel-1' } })
  replace.mockImplementation(async target =>
    setRoute(target.path, target.query as Record<string, string>)
  )
  await mountApp()
  await until(() => lastArg(replace), { path: '/channels/channel-1', query: {} })
  await flushPromises()
  equal([route.query.post, callCount(channelStore.selectChannel)], [undefined, 1])
  preferencesStore.preferences = { notify_desktop: 'none', notify_push: 'none' }
  await nextTick()
  await flushPromises()
  equal(callCount(channelStore.selectChannel), 1)
  equal([callCount(postsApi.get), callCount(replace)], [1, 1])
  setRoute('/admin')
  await nextTick()
  equal(route.path, '/admin')
})
it('resyncs device registration when the auth token changes', async () => {
  const fetchImpl = vi.fn().mockResolvedValue(fakeResponse())
  vi.stubGlobal('fetch', fetchImpl)
  vi.stubGlobal('Notification', FakeNotification)
  const store = await signIn('synthetic-first-token')
  await mountApp()
  await until(() => callCount(fetchImpl), 1)
  store.token = 'synthetic-second-token'
  await until(() => callCount(fetchImpl), 2)
  const authHeaders = fetchImpl.mock.calls.map(
    ([, init]) => (init?.headers as Record<string, string>).Authorization
  )
  equal(authHeaders, ['Bearer synthetic-first-token', 'Bearer synthetic-second-token'])
})
it('awaits keepalive detach before manual logout and ignores focus sync', async () => {
  const order: string[] = []
  const detachResponse = deferred<Response>()
  const fetchImpl = vi.fn((_url: string, init?: RequestInit) => {
    equal(init?.keepalive, true)
    order.push(init?.method === 'POST' ? 'register' : 'detach')
    return init?.method === 'POST' ? Promise.resolve(fakeResponse()) : detachResponse.promise
  })
  vi.stubGlobal('fetch', fetchImpl)
  const store = await signIn('synthetic-logout-token')
  await mountApp()
  const realWindow = window
  const replaceLocation = await stubWindowLocation()
  vi.stubGlobal('Notification', FakeNotification)
  localStorage.setItem(runtime.WEB_DEVICE_ID_KEY, 'web-logout-device')
  postClient.mockImplementation(async () => order.push('logout-request'))
  const loggingOut = store.logout()
  await until(() => order, ['detach'])
  realWindow.dispatchEvent(new Event('focus'))
  await flushPromises()
  equal(callCount(postClient), 0)
  detachResponse.resolve(fakeResponse())
  await loggingOut
  await flushPromises()
  equal(
    [order, lastArg(replaceLocation), store.token],
    [['detach', 'logout-request'], '/login', '']
  )
})
it('detaches before revoking all devices and skips duplicate logout detach', async () => {
  const order: string[] = []
  const fetchImpl = vi.fn(async (_url: string, init?: RequestInit) => {
    expect(init).toMatchObject({ method: 'DELETE', keepalive: true })
    order.push('detach')
    return fakeResponse()
  })
  vi.stubGlobal('fetch', fetchImpl)
  const replaceLocation = await stubWindowLocation()
  localStorage.setItem(runtime.WEB_DEVICE_ID_KEY, 'web-logout-all-device')
  revokeClient.mockImplementation(async () => order.push('revoke'))
  const store = await signIn('synthetic-logout-all-token')
  await store.logoutAllDevices()
  equal([order, lastArg(replaceLocation)], [['detach', 'revoke'], '/login'])
  equal([store.logoutReason, store.logoutAllInFlight, store.token], ['logout_all', false, ''])
})
it('waits for an in-flight device sync before detaching and logging out', async () => {
  const syncResponse = deferred<Response>()
  const order: string[] = []
  const fetchImpl = vi.fn((_url: string, init?: RequestInit) => {
    order.push(init?.method === 'POST' ? 'sync' : 'detach')
    return init?.method === 'POST' ? syncResponse.promise : Promise.resolve(fakeResponse())
  })
  vi.stubGlobal('fetch', fetchImpl)
  const replaceLocation = await stubWindowLocation()
  localStorage.setItem(runtime.WEB_DEVICE_ID_KEY, 'web-sync-logout-device')
  postClient.mockImplementation(async () => order.push('logout-request'))
  const token = 'synthetic-sync-logout-token'
  const store = await signIn(token)
  const syncOptions = { token, preferences: allPreferences, permission: 'granted' }
  const pendingSync = runtime.syncCurrentDevice(syncOptions)
  await until(() => order, ['sync'])
  const loggingOut = store.logout()
  await flushPromises()
  equal(order, ['sync'])
  syncResponse.resolve(fakeResponse())
  await expect(pendingSync).resolves.toBe(true)
  await loggingOut
  equal(order, ['sync', 'detach', 'logout-request'])
  equal([store.token, lastArg(replaceLocation)], ['', '/login'])
})
