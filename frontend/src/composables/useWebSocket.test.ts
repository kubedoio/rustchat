// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { log } from '@/utils/log'

const FIXED_CLIENT_MSG_ID = 'fixed-client-msg-id'
const JITTER_FACTOR = 0.5
const JITTER_MS = JITTER_FACTOR * 1000

// Module-level mocks shared by every fresh import of useWebSocket (vi.resetModules
// re-runs the module, but the hoisted mock objects persist within this file).
const mocks = vi.hoisted(() => {
  const authStore = {
    token: 'test-token',
    user: { id: 'user-1', username: 'alice', avatar_url: '/alice.png' },
    logout: vi.fn(),
    syncUserStatusSnapshot: vi.fn(),
  }
  const messageStore = {
    fetchMessages: vi.fn(),
    handleNewMessage: vi.fn(),
    handleMessageUpdate: vi.fn(),
    handleMessageDelete: vi.fn(),
    handleReactionAdded: vi.fn(),
    handleReactionRemoved: vi.fn(),
    handleAgentStreamChunk: vi.fn(),
    handleAgentStreamComplete: vi.fn(),
    handleAgentStreamError: vi.fn(),
    handleAgentError: vi.fn(),
    addOptimisticMessage: vi.fn(),
    updateOptimisticMessage: vi.fn(),
    messagesByChannel: {} as Record<string, Array<Record<string, unknown>>>,
  }
  const presenceStore = {
    addTypingUser: vi.fn(),
    removeTypingUser: vi.fn(),
    updatePresenceFromEvent: vi.fn(),
  }
  const mentionVersions = new Map<string, number>()
  const bumpMention = (channelId: string) => {
    mentionVersions.set(channelId, (mentionVersions.get(channelId) ?? 0) + 1)
  }
  const unreadStore = {
    handleUnreadUpdate: vi.fn((data: { channel_id: string }) => bumpMention(data.channel_id)),
    applyPostUnread: vi.fn((data: { channel_id: string }) => bumpMention(data.channel_id)),
    applySnapshot: vi.fn((items: Array<Record<string, unknown>>) => {
      for (const item of items) {
        const id = typeof item.channel_id === 'string' ? item.channel_id : ''
        if (!id) continue
        bumpMention(id)
        const unread =
          typeof item.unread_count === 'number'
            ? item.unread_count
            : typeof item.msg_count === 'number'
              ? item.msg_count
              : 0
        unreadStore.channelUnreads[id] = unread
        unreadStore.channelMentions[id] =
          typeof item.mention_count === 'number'
            ? item.mention_count
            : (unreadStore.channelMentions[id] ?? 0)
      }
    }),
    setChannelMentions: vi.fn((channelId: string) => bumpMention(channelId)),
    clearChannelUnread: vi.fn((channelId: string) => bumpMention(channelId)),
    getMentionVersion: vi.fn((channelId: string) => mentionVersions.get(channelId) ?? 0),
    bumpMentionVersion: vi.fn((channelId: string) => bumpMention(channelId)),
    channelUnreads: {} as Record<string, number>,
    channelMentions: {} as Record<string, number>,
  }
  const channelStore = {
    addChannel: vi.fn(),
    updateChannel: vi.fn(),
    removeChannel: vi.fn(),
    currentChannelId: null as string | null,
    channels: [] as Array<{
      id: string
      name: string
      unreadCount?: number
      mentionCount?: number
    }>,
  }
  const activityStore = {
    addActivity: vi.fn(),
    markActivityRead: vi.fn(),
    markAllActivitiesRead: vi.fn(),
    filter: null as string | null,
  }
  const toast = { success: vi.fn(), error: vi.fn(), info: vi.fn(), register: vi.fn() }
  return {
    authStore,
    messageStore,
    presenceStore,
    unreadStore,
    channelStore,
    activityStore,
    toast,
    postsApiCreate: vi.fn(),
    postToMessage: vi.fn(),
    randomUUID: vi.fn(),
    v4ApiGet: vi.fn(),
    applyUserStatusSnapshot: vi.fn(),
    getCachedCustomStatus: vi.fn(),
    parseV4UserCustomStatus: vi.fn(),
    mentionVersions,
  }
})

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('../features/auth/stores/authStore', () => ({
  useAuthStore: () => mocks.authStore,
}))
vi.mock('@/features/messages/stores/messageStore', () => ({
  useMessageStore: () => mocks.messageStore,
  postToMessage: (post: unknown) => mocks.postToMessage(post),
}))
vi.mock('../features/presence', () => ({
  usePresenceStore: () => mocks.presenceStore,
}))
vi.mock('@/features/unreads/stores/unreadStore', async importOriginal => {
  const actual = await importOriginal<typeof import('@/features/unreads/stores/unreadStore')>()
  return {
    toFinite: actual.toFinite,
    normalizeUnreadId: actual.normalizeUnreadId,
    useUnreadStore: () => mocks.unreadStore,
  }
})
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => mocks.channelStore,
}))
vi.mock('@/features/activity/stores/activityStore', () => ({
  useActivityStore: () => mocks.activityStore,
}))
vi.mock('./useToast', () => ({
  useToast: () => mocks.toast,
}))
vi.mock('../api/posts', () => ({
  postsApi: { create: mocks.postsApiCreate },
}))
vi.mock('../api/client', () => ({
  v4Api: { get: mocks.v4ApiGet },
}))
vi.mock('./useUserSummary', () => ({
  applyUserStatusSnapshot: mocks.applyUserStatusSnapshot,
  getCachedCustomStatus: mocks.getCachedCustomStatus,
  parseV4UserCustomStatus: mocks.parseV4UserCustomStatus,
}))

class FakeWebSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3
  static instances: FakeWebSocket[] = []

  url: string
  protocols: string[] | undefined
  sent: string[] = []
  onopen: (() => void) | null = null
  onclose: ((ev: { code: number; reason: string }) => void) | null = null
  onerror: ((ev: unknown) => void) | null = null
  onmessage: ((ev: { data: string }) => void) | null = null
  readyState = FakeWebSocket.CONNECTING

  constructor(url: string, protocols?: string[]) {
    this.url = url
    this.protocols = protocols
    FakeWebSocket.instances.push(this)
  }

  send(data: string) {
    this.sent.push(data)
  }

  close() {
    this.readyState = FakeWebSocket.CLOSED
  }

  // Test helpers simulating what the browser would deliver.
  open() {
    this.readyState = FakeWebSocket.OPEN
    this.onopen?.()
  }

  emitClose(code = 1000, reason = '') {
    this.readyState = FakeWebSocket.CLOSED
    this.onclose?.({ code, reason })
  }

  emitServerMessage(data: unknown) {
    this.onmessage?.({ data: JSON.stringify(data) })
  }
}

class FakeNotification {
  static instances: Array<{ title: string; options: unknown }> = []
  static permission: 'granted' | 'denied' | 'default' = 'granted'
  static requestPermission = vi.fn(async () => 'granted' as 'granted' | 'denied' | 'default')

  title: string
  options: unknown

  constructor(title: string, options?: unknown) {
    this.title = title
    this.options = options
    FakeNotification.instances.push({ title, options })
  }
}

function wsBaseUrl() {
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${protocol}//${window.location.host}/api/v4/websocket`
}

// Mirrors the backoff formula in useWebSocket.ts: `attempt` is the value of
// reconnectAttempts AFTER the increment performed when the timer is scheduled,
// and the cap is hardcoded to 30000 in the source (not RECONNECT_DELAY_MAX_MS).
function reconnectDelay(attempt: number) {
  return Math.min(1000 * Math.pow(1.5, attempt), 30000) + JITTER_MS
}

async function useFreshWebSocket() {
  const mod = await import('./useWebSocket')
  return mod.useWebSocket()
}

function lastSocket() {
  return FakeWebSocket.instances[FakeWebSocket.instances.length - 1]!
}

function openSocket(sock: FakeWebSocket) {
  sock.open()
}

async function connectSocket() {
  const ws = await useFreshWebSocket()
  ws.connect()
  const sock = FakeWebSocket.instances[0]!
  openSocket(sock)
  return sock
}

function emitEvent(sock: FakeWebSocket, event: string, data: unknown) {
  sock.emitServerMessage({ type: 'event', event, data })
}

function channelPayload(id: string, overrides: Record<string, unknown> = {}) {
  return {
    id,
    team_id: 'team-1',
    name: 'engineering',
    display_name: 'Engineering',
    type: 'O',
    header: 'Header',
    purpose: 'Purpose',
    create_at: 1700000000000,
    creator_id: 'user-9',
    ...overrides,
  }
}

function sentFrames(sock: FakeWebSocket) {
  return sock.sent.map(frame => JSON.parse(frame))
}

function reconnectActions(sock: FakeWebSocket) {
  return sentFrames(sock).filter(frame => frame.action === 'reconnect')
}

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(r => {
    resolve = r
  })
  return { promise, resolve }
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

describe('useWebSocket', () => {
  beforeEach(() => {
    // The composable keeps singleton state at module level; every test needs a
    // fresh module so refs, wsConnectionId and wsLastSeq do not leak between tests.
    vi.resetModules()
    vi.useFakeTimers()
    vi.clearAllMocks()
    vi.restoreAllMocks()
    // Deterministic jitter: Math.random() -> 0.5, so jitter is always 500ms.
    vi.spyOn(Math, 'random').mockReturnValue(JITTER_FACTOR)

    FakeWebSocket.instances = []
    FakeNotification.instances = []
    FakeNotification.permission = 'granted'

    vi.stubGlobal('WebSocket', FakeWebSocket)
    vi.stubGlobal('Notification', FakeNotification)
    vi.stubGlobal('crypto', { randomUUID: mocks.randomUUID })

    mocks.authStore.token = 'test-token'
    mocks.authStore.user = { id: 'user-1', username: 'alice', avatar_url: '/alice.png' }
    mocks.authStore.logout.mockResolvedValue(undefined)
    mocks.channelStore.currentChannelId = null
    mocks.channelStore.channels = []
    mocks.channelStore.addChannel.mockReset()
    mocks.channelStore.updateChannel.mockReset()
    mocks.channelStore.removeChannel.mockReset()
    mocks.applyUserStatusSnapshot.mockReset()
    mocks.getCachedCustomStatus.mockReset()
    mocks.parseV4UserCustomStatus.mockReset()
    mocks.authStore.syncUserStatusSnapshot.mockReset()
    mocks.activityStore.filter = null
    mocks.mentionVersions.clear()
    mocks.unreadStore.channelUnreads = {}
    mocks.unreadStore.channelMentions = {}
    mocks.v4ApiGet.mockReset()
    mocks.messageStore.messagesByChannel = {}
    mocks.messageStore.addOptimisticMessage.mockImplementation((msg: Record<string, unknown>) => {
      const channelId = msg.channelId as string
      const list = (mocks.messageStore.messagesByChannel[channelId] ??= [])
      list.push(msg)
    })
    mocks.postToMessage.mockImplementation((post: Record<string, unknown>) => ({
      id: post.id,
      channelId: post.channel_id,
      content: post.message,
      status: 'delivered',
    }))
    mocks.randomUUID.mockReturnValue(FIXED_CLIENT_MSG_ID)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('does not create a WebSocket when there is no auth token', async () => {
    mocks.authStore.token = ''
    const ws = await useFreshWebSocket()

    ws.connect()

    expect(FakeWebSocket.instances).toHaveLength(0)
  })

  it('connects with the auth token as subprotocol and reports connected state', async () => {
    const ws = await useFreshWebSocket()

    ws.connect()

    expect(FakeWebSocket.instances).toHaveLength(1)
    const sock = FakeWebSocket.instances[0]!
    expect(sock.url).toBe(wsBaseUrl())
    expect(sock.protocols).toEqual(['test-token'])
    expect(ws.connected.value).toBe(false)

    openSocket(sock)

    expect(ws.connected.value).toBe(true)
    expect(ws.connectionStatus.value).toBe('connected')
    expect(ws.disconnectedAt.value).toBeNull()
    expect(ws.connectionError.value).toBeNull()

    // A second connect while the socket is OPEN must not open another socket.
    ws.connect()
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('surfaces connection errors as toasts', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!

    sock.onerror?.(new Error('refused'))

    expect(mocks.toast.error).toHaveBeenCalledWith(
      'Real-time connection error',
      'The connection to the server was refused. Please check your network.'
    )
  })

  it('reconnects after a normal close with exponential backoff and resumes the session', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    // Capture the connection id from hello and track the highest envelope seq.
    sock.emitServerMessage({ type: 'event', event: 'hello', data: { connection_id: 'conn-abc' } })
    sock.emitServerMessage({ type: 'event', event: 'ack', seq: 7, data: null })
    sock.emitServerMessage({ type: 'event', event: 'ack', seq: 3, data: null })

    sock.emitClose(1000, '')
    expect(ws.connected.value).toBe(false)
    expect(ws.reconnectAttempt.value).toBe(1)
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(ws.disconnectedAt.value).not.toBeNull()

    // Attempt 1 backoff: min(1000 * 1.5^1, 30000) + 500ms jitter = 2000ms.
    vi.advanceTimersByTime(reconnectDelay(1) - 1)
    expect(FakeWebSocket.instances).toHaveLength(1)
    vi.advanceTimersByTime(1)
    expect(FakeWebSocket.instances).toHaveLength(2)

    const resumed = FakeWebSocket.instances[1]!
    expect(resumed.url).toBe(`${wsBaseUrl()}?connection_id=conn-abc&sequence_number=7`)
    expect(resumed.protocols).toEqual(['test-token'])
  })

  it('increases the backoff for the second attempt', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    openSocket(FakeWebSocket.instances[0]!)

    FakeWebSocket.instances[0]!.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(2)

    FakeWebSocket.instances[1]!.emitClose(1000, '')

    // Attempt 2 backoff: min(1000 * 1.5^2, 30000) + 500ms jitter = 2750ms.
    vi.advanceTimersByTime(reconnectDelay(2) - 1)
    expect(FakeWebSocket.instances).toHaveLength(2)
    vi.advanceTimersByTime(1)
    expect(FakeWebSocket.instances).toHaveLength(3)
  })

  it('caps the backoff at 30s and stops reconnecting after MAX_RECONNECT_ATTEMPTS', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    openSocket(FakeWebSocket.instances[0]!)

    // Attempts 1..8 each create one follow-up socket (2..9).
    for (let attempt = 1; attempt <= 8; attempt++) {
      lastSocket().emitClose(1000, '')
      vi.advanceTimersByTime(reconnectDelay(attempt))
      expect(FakeWebSocket.instances).toHaveLength(attempt + 1)
    }

    // Attempt 9: 1000 * 1.5^9 exceeds the hardcoded 30s cap, so the delay is
    // 30000 + 500ms jitter = 30500ms (not the uncapped 38443ms).
    lastSocket().emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(9) - 1)
    expect(FakeWebSocket.instances).toHaveLength(9)
    vi.advanceTimersByTime(1)
    expect(FakeWebSocket.instances).toHaveLength(10)
    expect(ws.reconnectAttempt.value).toBe(9)
    // The 30s elapsed-time threshold (measured from the first close) already
    // moved the status to failed while a retry is still pending (the retry
    // guard uses reconnectAttempts < MAX).
    expect(ws.connectionStatus.value).toBe('failed')

    // Attempt 10 still passes the `reconnectAttempts < MAX_RECONNECT_ATTEMPTS`
    // guard, so one more retry is scheduled. The status stays 'failed' because
    // reconnectAttempt >= MAX.
    lastSocket().emitClose(1000, '')
    expect(ws.reconnectAttempt.value).toBe(10)
    expect(ws.connectionStatus.value).toBe('failed')
    vi.advanceTimersByTime(reconnectDelay(10))
    expect(FakeWebSocket.instances).toHaveLength(11)

    // Attempt 11: reconnectAttempts (10) is no longer < MAX_RECONNECT_ATTEMPTS
    // (10), so no timer is scheduled and no further sockets are created.
    lastSocket().emitClose(1000, '')
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(11)
    expect(ws.reconnectAttempt.value).toBe(11)
    expect(ws.connectionStatus.value).toBe('failed')
  })

  it('keeps the outage clock and status progression across failed retry sockets', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    first.emitClose(1006, 'network lost')
    const outageStartedAt = ws.disconnectedAt.value!.getTime()
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(vi.getTimerCount()).toBe(3)

    // Retry attempt 1 fires at 2000ms. Its immediate close must not reset the
    // outage clock, regress status, or leak an extra status interval.
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(2)
    FakeWebSocket.instances[1]!.emitClose(1006, 'retry failed')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(vi.getTimerCount()).toBe(3)

    // Retry attempt 2 fires at 4750ms total and closes immediately.
    vi.advanceTimersByTime(reconnectDelay(2))
    expect(FakeWebSocket.instances).toHaveLength(3)
    FakeWebSocket.instances[2]!.emitClose(1006, 'retry failed')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(vi.getTimerCount()).toBe(3)

    // The 5s threshold is measured from the first close, not from retry 2's
    // close at 4750ms.
    vi.advanceTimersByTime(250)
    expect(ws.connectionStatus.value).toBe('disconnected')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)

    // Retry attempt 3 fires at 8625ms total and closes while disconnected; the
    // close must not regress the status to reconnecting.
    vi.advanceTimersByTime(3625)
    expect(FakeWebSocket.instances).toHaveLength(4)
    FakeWebSocket.instances[3]!.emitClose(1006, 'retry failed')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)
    expect(ws.connectionStatus.value).toBe('disconnected')
    expect(vi.getTimerCount()).toBe(3)

    // Retries 4 and 5 also close immediately; status stays disconnected.
    vi.advanceTimersByTime(reconnectDelay(4))
    expect(FakeWebSocket.instances).toHaveLength(5)
    FakeWebSocket.instances[4]!.emitClose(1006, 'retry failed')
    expect(ws.connectionStatus.value).toBe('disconnected')

    vi.advanceTimersByTime(reconnectDelay(5))
    expect(FakeWebSocket.instances).toHaveLength(6)
    FakeWebSocket.instances[5]!.emitClose(1006, 'retry failed')
    expect(ws.connectionStatus.value).toBe('disconnected')

    // t = 22281.25ms; advance to the 30s threshold measured from the first
    // close. The status timer and countdown stop, leaving only retry 6 pending.
    vi.advanceTimersByTime(7718.75)
    expect(ws.connectionStatus.value).toBe('failed')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)
    expect(vi.getTimerCount()).toBe(1)

    // Retry attempt 6 fires at 34171.875ms and closes; failed stays failed and
    // only the next retry timer remains.
    vi.advanceTimersByTime(4171.875)
    expect(FakeWebSocket.instances).toHaveLength(7)
    FakeWebSocket.instances[6]!.emitClose(1006, 'retry failed')
    expect(ws.disconnectedAt.value!.getTime()).toBe(outageStartedAt)
    expect(ws.connectionStatus.value).toBe('failed')
    expect(vi.getTimerCount()).toBe(1)
  })

  it('progresses through reconnecting, disconnected, and failed by elapsed time in production', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1006, 'network lost')
    expect(ws.connectionStatus.value).toBe('reconnecting')

    // Elapsed-time transitions must work without E2E reconnect suspension.
    vi.advanceTimersByTime(4999)
    expect(ws.connectionStatus.value).toBe('reconnecting')

    vi.advanceTimersByTime(1)
    expect(ws.connectionStatus.value).toBe('disconnected')

    vi.advanceTimersByTime(24_999)
    expect(ws.connectionStatus.value).toBe('disconnected')

    vi.advanceTimersByTime(1)
    expect(ws.connectionStatus.value).toBe('failed')

    // The status timer stops once failed; no later tick changes the state.
    vi.advanceTimersByTime(60_000)
    expect(ws.connectionStatus.value).toBe('failed')
  })

  it('moves to failed immediately when reconnectAttempt reaches MAX_RECONNECT_ATTEMPTS', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    for (let attempt = 1; attempt < 10; attempt++) {
      sock.emitClose(1006, '')
    }
    expect(ws.reconnectAttempt.value).toBe(9)
    expect(ws.connectionStatus.value).toBe('reconnecting')

    // The 10th close hits reconnectAttempt >= MAX and still schedules the last
    // retry because the scheduling guard checks reconnectAttempts (9 < 10).
    sock.emitClose(1006, '')
    expect(ws.reconnectAttempt.value).toBe(10)
    expect(ws.connectionStatus.value).toBe('failed')
    vi.advanceTimersByTime(reconnectDelay(10))
    expect(FakeWebSocket.instances).toHaveLength(2)

    // Closing that final retry (attempt 11) is terminal: no retry is scheduled
    // and every timer is cleared.
    lastSocket().emitClose(1006, '')
    expect(ws.reconnectAttempt.value).toBe(11)
    expect(ws.connectionStatus.value).toBe('failed')
    expect(vi.getTimerCount()).toBe(0)

    vi.advanceTimersByTime(60_000)
    expect(FakeWebSocket.instances).toHaveLength(2)
    expect(ws.connectionStatus.value).toBe('failed')
  })

  it('stops the production status timer on explicit disconnect without a later status flip', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1006, 'network lost')
    vi.advanceTimersByTime(5000)
    expect(ws.connectionStatus.value).toBe('disconnected')
    expect(vi.getTimerCount()).toBeGreaterThan(0)

    ws.disconnect()
    // Explicit disconnect keeps its existing 'reconnecting' status semantics,
    // but stops the status timer so it cannot later flip to failed.
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(vi.getTimerCount()).toBe(0)

    vi.advanceTimersByTime(120_000)
    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(FakeWebSocket.instances).toHaveLength(2)
  })

  it('returns to connected and stops the status timer when the socket reopens', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    first.emitClose(1006, 'network lost')
    vi.advanceTimersByTime(3000)
    expect(ws.connectionStatus.value).toBe('reconnecting')

    // The scheduled reconnect creates a new socket; opening it restores connected.
    expect(FakeWebSocket.instances).toHaveLength(2)
    const resumed = FakeWebSocket.instances[1]!
    openSocket(resumed)
    expect(ws.connectionStatus.value).toBe('connected')
    expect(ws.disconnectedAt.value).toBeNull()

    // No status timer is left to flip the state after the 5s/30s thresholds.
    vi.advanceTimersByTime(60_000)
    expect(ws.connectionStatus.value).toBe('connected')
    expect(vi.getTimerCount()).toBe(0)
  })

  it('stops the status timer when reconnecting from the disconnected state', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    first.emitClose(1006, 'network lost')
    vi.advanceTimersByTime(5000)
    expect(ws.connectionStatus.value).toBe('disconnected')

    const resumed = FakeWebSocket.instances[1]!
    openSocket(resumed)
    expect(ws.connectionStatus.value).toBe('connected')

    vi.advanceTimersByTime(60_000)
    expect(ws.connectionStatus.value).toBe('connected')
    expect(vi.getTimerCount()).toBe(0)
  })

  it('suppresses automatic reconnect timers but keeps status transitions while E2E suspended', async () => {
    const { useWebSocket: createWebSocket, setE2EReconnectSuspended } =
      await import('./useWebSocket')
    setE2EReconnectSuspended(true)
    const ws = createWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1006, 'network lost')
    expect(ws.connectionStatus.value).toBe('reconnecting')

    vi.advanceTimersByTime(5000)
    expect(ws.connectionStatus.value).toBe('disconnected')
    expect(FakeWebSocket.instances).toHaveLength(1)

    vi.advanceTimersByTime(25_000)
    expect(ws.connectionStatus.value).toBe('failed')
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('runs a per-second countdown while waiting for the next retry', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1000, '')

    // startCountdown uses min(1000 * 1.5^1, RECONNECT_DELAY_MAX_MS) / 1000 = 1.5.
    expect(ws.nextRetryIn.value).toBe(1.5)
    vi.advanceTimersByTime(1000)
    expect(ws.nextRetryIn.value).toBe(0.5)

    // The interval decrements whole seconds, so a fractional start overshoots
    // slightly below zero before the countdown stops (current behavior).
    vi.advanceTimersByTime(1000)
    expect(ws.nextRetryIn.value).toBe(-0.5)
    vi.advanceTimersByTime(10_000)
    expect(ws.nextRetryIn.value).toBe(-0.5)
  })

  it('logs the user out and never reconnects when the close event signals token expiry', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1008, 'Invalid session token')

    expect(mocks.authStore.logout).toHaveBeenCalledTimes(1)
    expect(mocks.authStore.logout).toHaveBeenCalledWith('expired')
    // The terminal branch stops the status and countdown timers so they cannot
    // leak or flip the status when no reconnect is planned.
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(ws.reconnectAttempt.value).toBe(0)
    // status remains 'reconnecting' (the onclose update ran before the early
    // return), but the stopped timer never advances it to disconnected/failed.
    expect(ws.connectionStatus.value).toBe('reconnecting')
  })

  it('treats an "authentication token expired" close reason as auth expiry without code 1008', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1006, 'authentication token expired')

    expect(mocks.authStore.logout).toHaveBeenCalledWith('expired')
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(ws.connectionStatus.value).toBe('reconnecting')
  })

  it('does not schedule a reconnect when the auth token is already gone at close time', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    mocks.authStore.token = ''
    sock.emitClose(1000, '')

    expect(mocks.authStore.logout).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(ws.reconnectAttempt.value).toBe(0)
    expect(ws.connectionStatus.value).toBe('reconnecting')
  })

  it('resends channel subscriptions on open and dedupes repeated subscribe calls', async () => {
    const ws = await useFreshWebSocket()
    ws.subscribe('channel-1')
    ws.subscribe('channel-2')
    ws.subscribe('channel-1') // duplicate, must not produce a second command

    ws.connect()
    const sock = FakeWebSocket.instances[0]!

    // Nothing is sent before the socket is open.
    expect(sock.sent).toHaveLength(0)

    openSocket(sock)

    const frames = sentFrames(sock)
    expect(frames).toHaveLength(2)
    expect(frames).toContainEqual({
      type: 'command',
      event: 'subscribe_channel',
      channel_id: 'channel-1',
      data: {},
    })
    expect(frames).toContainEqual({
      type: 'command',
      event: 'subscribe_channel',
      channel_id: 'channel-2',
      data: {},
    })

    ws.unsubscribe('channel-2')
    expect(sentFrames(sock)).toContainEqual({
      type: 'command',
      event: 'unsubscribe_channel',
      channel_id: 'channel-2',
      data: {},
    })
  })

  it('resubscribes and requests a reconnect snapshot after a dropped connection is restored', async () => {
    const ws = await useFreshWebSocket()
    ws.subscribe('channel-1')
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(2)

    const resumed = FakeWebSocket.instances[1]!
    openSocket(resumed)

    const frames = sentFrames(resumed)
    expect(frames).toContainEqual({
      type: 'command',
      event: 'subscribe_channel',
      channel_id: 'channel-1',
      data: {},
    })
    expect(frames).toContainEqual({ action: 'reconnect', seq: 1, data: {} })
    expect(ws.reconnectAttempt.value).toBe(0)
    expect(ws.connectionStatus.value).toBe('connected')
  })

  it('refetches messages for the current channel when the socket opens', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()

    ws.connect()
    openSocket(FakeWebSocket.instances[0]!)

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
  })

  it('dispatches normalized event payloads to onEvent listeners and offEvent removes them', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const listener = vi.fn()
    ws.onEvent('posted', listener)

    const payload = {
      post: { id: 'post-1', channel_id: 'channel-9', user_id: 'user-1', message: 'hi' },
    }
    sock.emitServerMessage({ type: 'event', event: 'posted', data: payload })

    expect(listener).toHaveBeenCalledTimes(1)
    expect(listener).toHaveBeenCalledWith(payload)
    // Own messages in this test must not trigger a desktop notification.
    expect(FakeNotification.instances).toHaveLength(0)

    ws.offEvent('posted', listener)
    sock.emitServerMessage({ type: 'event', event: 'posted', data: payload })
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('ignores malformed JSON frames without crashing or notifying listeners', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const listener = vi.fn()
    ws.onEvent('posted', listener)

    expect(() => sock.onmessage?.({ data: '{"event": ' })).not.toThrow()
    expect(listener).not.toHaveBeenCalled()
    expect(ws.connected.value).toBe(true)
  })

  it('shows a desktop notification for new messages from other users in other channels', async () => {
    mocks.channelStore.currentChannelId = 'channel-1'
    mocks.channelStore.channels = [{ id: 'channel-2', name: 'general' }]
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'posted',
      channel_id: 'channel-2',
      data: {
        post: {
          id: 'post-9',
          channel_id: 'channel-2',
          user_id: 'user-2',
          username: 'bob',
          message: 'hey there',
        },
      },
    })

    expect(mocks.messageStore.handleNewMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        id: 'post-9',
        channel_id: 'channel-2',
        user_id: 'user-2',
        message: 'hey there',
      })
    )
    expect(FakeNotification.instances).toHaveLength(1)
    expect(FakeNotification.instances[0]!.title).toBe('#general - bob')
    expect(FakeNotification.instances[0]!.options).toEqual({
      body: 'hey there',
      icon: '/favicon.ico',
    })
  })

  it('updates messages from v4 post_edited JSON-string and object post payloads', async () => {
    const sock = await connectSocket()
    const mmPostId = 'nretnretnfytdyetnretnretnr'
    const mmChannelId = 'retnretnrjbnfytnretnretnre'
    const post = {
      id: mmPostId,
      channel_id: mmChannelId,
      message: 'edited!',
      edit_at: 1700000005000,
      is_pinned: true,
    }

    emitEvent(sock, 'post_edited', { post: JSON.stringify(post) })

    expect(mocks.messageStore.handleMessageUpdate).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.handleMessageUpdate).toHaveBeenLastCalledWith({
      ...post,
      id: '11111111-1111-4111-8111-111111111111',
      channel_id: '22222222-2222-4222-8222-222222222222',
    })

    emitEvent(sock, 'post_edited', { post })

    expect(mocks.messageStore.handleMessageUpdate).toHaveBeenCalledTimes(2)
    expect(mocks.messageStore.handleMessageUpdate).toHaveBeenLastCalledWith({
      ...post,
      id: '11111111-1111-4111-8111-111111111111',
      channel_id: '22222222-2222-4222-8222-222222222222',
    })
  })

  it('still applies legacy unwrapped partial post_edited updates with normalized ids', async () => {
    const sock = await connectSocket()

    emitEvent(sock, 'post_edited', {
      id: 'nretnretnfytdyetnretnretnr',
      reply_count_inc: 1,
    })

    expect(mocks.messageStore.handleMessageUpdate).toHaveBeenCalledWith({
      id: '11111111-1111-4111-8111-111111111111',
      reply_count_inc: 1,
    })
  })

  it('deletes messages from v4 post_deleted JSON-string, object, and legacy payloads', async () => {
    const sock = await connectSocket()
    const mmPostId = 'nretnretnfytdyetnretnretnr'
    const normalizedId = '11111111-1111-4111-8111-111111111111'

    emitEvent(sock, 'post_deleted', {
      post: JSON.stringify({ id: mmPostId, channel_id: 'retnretnrjbnfytnretnretnre' }),
    })
    expect(mocks.messageStore.handleMessageDelete).toHaveBeenNthCalledWith(1, normalizedId)

    emitEvent(sock, 'post_deleted', { post: { id: mmPostId } })
    expect(mocks.messageStore.handleMessageDelete).toHaveBeenNthCalledWith(2, normalizedId)

    emitEvent(sock, 'post_deleted', { post_id: mmPostId })
    expect(mocks.messageStore.handleMessageDelete).toHaveBeenNthCalledWith(3, normalizedId)

    expect(mocks.messageStore.handleMessageDelete).toHaveBeenCalledTimes(3)
  })

  it('sends messages optimistically and reconciles them with the REST response', async () => {
    const ws = await useFreshWebSocket()
    mocks.postsApiCreate.mockResolvedValue({
      data: {
        id: 'server-post-1',
        channel_id: 'channel-1',
        user_id: 'user-1',
        message: 'hello',
        seq: 5,
      },
    })

    await ws.sendMessage('channel-1', 'hello')

    expect(mocks.randomUUID).toHaveBeenCalledTimes(1)
    expect(mocks.postsApiCreate).toHaveBeenCalledWith({
      channel_id: 'channel-1',
      message: 'hello',
      root_post_id: undefined,
      file_ids: [],
      client_msg_id: FIXED_CLIENT_MSG_ID,
    })
    expect(mocks.messageStore.addOptimisticMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        id: FIXED_CLIENT_MSG_ID,
        clientMsgId: FIXED_CLIENT_MSG_ID,
        channelId: 'channel-1',
        userId: 'user-1',
        username: 'alice',
        content: 'hello',
        status: 'sending',
      })
    )
    expect(mocks.postToMessage).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'server-post-1', message: 'hello' })
    )
    expect(mocks.messageStore.updateOptimisticMessage).toHaveBeenCalledWith(FIXED_CLIENT_MSG_ID, {
      id: 'server-post-1',
      channelId: 'channel-1',
      content: 'hello',
      status: 'delivered',
    })
  })

  it('marks the optimistic message as failed when the REST call rejects', async () => {
    const ws = await useFreshWebSocket()
    mocks.postsApiCreate.mockRejectedValue(new Error('network down'))

    await ws.sendMessage('channel-1', 'oops')

    expect(mocks.messageStore.updateOptimisticMessage).not.toHaveBeenCalled()
    const stored = mocks.messageStore.messagesByChannel['channel-1']
    expect(stored).toHaveLength(1)
    expect(stored![0]).toMatchObject({ id: FIXED_CLIENT_MSG_ID, status: 'failed' })
  })

  it('disconnects, resets the session, and does not resume the old connection', async () => {
    const ws = await useFreshWebSocket()
    ws.subscribe('channel-1')
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    sock.emitServerMessage({ type: 'event', event: 'hello', data: { connection_id: 'conn-abc' } })
    sock.emitServerMessage({ type: 'event', event: 'ack', seq: 4, data: null })

    ws.disconnect()

    expect(sock.readyState).toBe(FakeWebSocket.CLOSED)
    expect(ws.connected.value).toBe(false)
    // NOTE: connectionStatus becomes 'reconnecting' after an explicit
    // disconnect() because updateConnectionStatus treats a null disconnectedAt
    // as "reconnecting" (current behavior, arguably should be 'disconnected').
    expect(ws.connectionStatus.value).toBe('reconnecting')

    ws.connect()
    expect(FakeWebSocket.instances).toHaveLength(2)
    const second = FakeWebSocket.instances[1]!
    // reconnectAttempts was reset, so the fresh connect carries no resume params.
    expect(second.url).toBe(wsBaseUrl())
    openSocket(second)
    // Subscriptions were cleared by disconnect(), so nothing is re-sent.
    expect(sentFrames(second)).toHaveLength(0)

    // Even after a subsequent drop from the fresh session (reconnectAttempts
    // becomes 1), the URL carries no connection_id because disconnect() reset it.
    second.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(3)
    expect(FakeWebSocket.instances[2]!.url).toBe(wsBaseUrl())
  })

  it('clears a pending reconnect timer on disconnect', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1000, '') // schedules a reconnect in 2000ms
    ws.disconnect()

    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('does not reconnect when the browser delivers a close event after an explicit disconnect()', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    ws.disconnect()
    // A real browser still delivers a close event after a client-side close().
    // disconnect() detaches the socket's handlers before closing, so the close
    // event must not run the reconnect path for an intentional disconnect
    // (#320): no timer is armed, no state is mutated afterwards.
    sock.emitClose(1006, '')

    expect(ws.connected.value).toBe(false)
    expect(ws.reconnectAttempt.value).toBe(0)
    expect(ws.disconnectedAt.value).toBeNull()
    expect(ws.nextRetryIn.value).toBe(0)

    // Generous window: well past every backoff delay (capped at 30s + jitter).
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('tolerates a double disconnect without scheduling any reconnect', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    ws.disconnect()
    ws.disconnect()
    // Late browser-delivered close events for the intentionally closed socket.
    sock.emitClose(1006, '')
    sock.emitClose(1006, '')

    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(ws.reconnectAttempt.value).toBe(0)
  })

  it('handles rapid connect → disconnect → connect cycles without ghost reconnects', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    ws.disconnect()
    ws.connect()
    ws.disconnect()
    ws.connect()
    expect(FakeWebSocket.instances).toHaveLength(3)

    // The browser delivers close events for the two sockets that disconnect()
    // closed. Their handlers are detached, so neither may clobber the state of
    // the live third socket nor schedule a reconnect.
    FakeWebSocket.instances[0]!.emitClose(1006, '')
    FakeWebSocket.instances[1]!.emitClose(1006, '')

    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(3)

    const third = FakeWebSocket.instances[2]!
    openSocket(third)
    expect(ws.connected.value).toBe(true)

    // A genuine abnormal close of the live socket must still reconnect.
    third.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(4)
  })

  it('closes and detaches a CONNECTING socket replaced by a second connect() so its late close cannot ghost-reconnect', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    expect(first.readyState).toBe(FakeWebSocket.CONNECTING)

    // A second connect() before the first socket opens replaces it. The
    // orphaned CONNECTING socket must be closed with its handlers detached
    // so it cannot interfere with the live replacement (#320).
    ws.connect()
    expect(FakeWebSocket.instances).toHaveLength(2)
    const second = FakeWebSocket.instances[1]!
    expect(first.readyState).toBe(FakeWebSocket.CLOSED)
    expect(first.onclose).toBeNull()
    expect(first.onerror).toBeNull()
    expect(first.onopen).toBeNull()
    expect(first.onmessage).toBeNull()

    // The browser later delivers the orphaned socket's failure as a close
    // event; it must not clobber the live socket's state nor arm a
    // reconnect timer.
    first.emitClose(1006, '')
    expect(ws.connected.value).toBe(false)
    expect(ws.reconnectAttempt.value).toBe(0)
    expect(ws.disconnectedAt.value).toBeNull()
    expect(ws.nextRetryIn.value).toBe(0)

    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(2)

    // The live replacement socket behaves normally: it opens, and a
    // genuine abnormal close still reconnects on schedule.
    openSocket(second)
    expect(ws.connected.value).toBe(true)
    second.emitClose(1000, '')
    expect(ws.reconnectAttempt.value).toBe(1)
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(3)
  })

  it('adds activity_created events to the activity store using the shared mapper', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const payload = {
      id: '11111111-1111-4111-8111-111111111111',
      type: 'mention',
      actor_id: '22222222-2222-4222-8222-222222222222',
      actor_username: 'bob',
      actor_avatar_url: '/bob.png',
      channel_id: '33333333-3333-4333-8333-333333333333',
      channel_name: 'general',
      team_id: '44444444-4444-4444-8444-444444444444',
      team_name: 'Engineering',
      post_id: '55555555-5555-4555-8555-555555555555',
      root_id: '66666666-6666-4666-8666-666666666666',
      message_text: 'hey @alice',
      reaction: 'thumbsup',
      read: false,
      created_at: '2026-11-27T10:00:00.000Z',
    }

    sock.emitServerMessage({ type: 'event', event: 'activity_created', data: payload })

    expect(mocks.activityStore.addActivity).toHaveBeenCalledTimes(1)
    expect(mocks.activityStore.addActivity).toHaveBeenCalledWith({
      id: payload.id,
      type: 'mention',
      actorId: payload.actor_id,
      actorUsername: 'bob',
      actorAvatarUrl: '/bob.png',
      channelId: payload.channel_id,
      channelName: 'general',
      teamId: payload.team_id,
      teamName: 'Engineering',
      postId: payload.post_id,
      rootId: payload.root_id,
      message: 'hey @alice',
      reaction: 'thumbsup',
      read: false,
      createdAt: new Date(payload.created_at),
    })
  })

  it('drops realtime activity_created events that do not match the active filter', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const basePayload = {
      type: 'mention',
      actor_id: '22222222-2222-4222-8222-222222222222',
      actor_username: 'bob',
      channel_id: '33333333-3333-4333-8333-333333333333',
      channel_name: 'general',
      team_id: '44444444-4444-4444-8444-444444444444',
      team_name: 'Engineering',
      post_id: '55555555-5555-4555-8555-555555555555',
      message_text: 'hey @alice',
      read: false,
      created_at: '2026-11-27T10:00:00.000Z',
    }

    mocks.activityStore.filter = 'mention'

    sock.emitServerMessage({
      type: 'event',
      event: 'activity_created',
      // A reaction activity must not leak into a mention-filtered feed.
      data: { ...basePayload, id: 'activity-reaction', type: 'reaction' },
    })
    expect(mocks.activityStore.addActivity).not.toHaveBeenCalled()

    sock.emitServerMessage({
      type: 'event',
      event: 'activity_created',
      data: { ...basePayload, id: 'activity-mention', type: 'mention' },
    })
    expect(mocks.activityStore.addActivity).toHaveBeenCalledTimes(1)
    expect(mocks.activityStore.addActivity).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'activity-mention', type: 'mention' })
    )

    // No active filter: every activity type is accepted again.
    mocks.activityStore.filter = null
    sock.emitServerMessage({
      type: 'event',
      event: 'activity_created',
      data: { ...basePayload, id: 'activity-reaction-unfiltered', type: 'reaction' },
    })
    expect(mocks.activityStore.addActivity).toHaveBeenCalledTimes(2)
    expect(mocks.activityStore.addActivity).toHaveBeenLastCalledWith(
      expect.objectContaining({ id: 'activity-reaction-unfiltered', type: 'reaction' })
    )
  })

  it('ignores malformed activity_created payloads instead of adding broken entries', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'activity_created',
      data: { activity_id: 'activity-1', user_id: 'user-1', type: 'mention' },
    })
    sock.emitServerMessage({ type: 'event', event: 'activity_created', data: null })

    expect(mocks.activityStore.addActivity).not.toHaveBeenCalled()
  })

  it('marks activities read from activity_read single-id and list payloads', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'activity_read',
      data: { activity_ids: ['activity-1', 'activity-2', 'activity-1'] },
    })
    sock.emitServerMessage({
      type: 'event',
      event: 'activity_read',
      data: { activity_id: 'activity-3' },
    })

    expect(mocks.activityStore.markActivityRead.mock.calls).toEqual([
      ['activity-1'],
      ['activity-2'],
      ['activity-3'],
    ])
    expect(mocks.activityStore.markAllActivitiesRead).not.toHaveBeenCalled()
  })

  it('marks every activity read when activity_read carries all_read', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'activity_read',
      data: { all_read: true },
    })

    expect(mocks.activityStore.markAllActivitiesRead).toHaveBeenCalledTimes(1)
    expect(mocks.activityStore.markActivityRead).not.toHaveBeenCalled()
  })

  it('refreshes the current channel and requests a snapshot on resync_required', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    // Opening also refreshes the current channel; isolate the resync call.
    mocks.messageStore.fetchMessages.mockClear()

    expect(() =>
      sock.emitServerMessage({
        type: 'event',
        event: 'resync_required',
        data: { reason: 'hub_lagged', connection_id: 'conn-resync', last_seq: 42 },
      })
    ).not.toThrow()

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(reconnectActions(sock)).toHaveLength(1)
  })

  it('coalesces resync_required frames that arrive within one second', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    mocks.messageStore.fetchMessages.mockClear()

    const frame = {
      type: 'event',
      event: 'resync_required',
      data: { reason: 'queue_full' },
    }
    sock.emitServerMessage(frame)
    // A burst (e.g. one signal per dropped buffered event) must not create a
    // snapshot storm.
    sock.emitServerMessage(frame)
    sock.emitServerMessage(frame)

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(reconnectActions(sock)).toHaveLength(1)
  })

  it('allows another resync_required after the coalescing window', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    mocks.messageStore.fetchMessages.mockClear()

    const frame = {
      type: 'event',
      event: 'resync_required',
      data: { reason: 'durable_watermark_behind' },
    }
    sock.emitServerMessage(frame)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)

    vi.advanceTimersByTime(1000)
    sock.emitServerMessage(frame)

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(2)
    expect(reconnectActions(sock)).toHaveLength(2)
  })

  it('treats unknown resync reasons as a resync request', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    mocks.messageStore.fetchMessages.mockClear()

    expect(() =>
      sock.emitServerMessage({
        type: 'event',
        event: 'resync_required',
        data: { reason: 'some_future_reason' },
      })
    ).not.toThrow()

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(reconnectActions(sock)).toHaveLength(1)
  })

  it('resync_required without a selected channel still requests a snapshot', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'resync_required',
      data: { reason: 'session_expired' },
    })

    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(reconnectActions(sock)).toHaveLength(1)
  })

  it('does not request a second snapshot when a pre-hello resync_required follows a reconnect snapshot request', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    first.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    const resumed = FakeWebSocket.instances[1]!
    // Opening after a reconnect already requests a snapshot.
    openSocket(resumed)
    expect(reconnectActions(resumed)).toHaveLength(1)

    // The server could not resume and emits resync_required before hello.
    // That signal is covered by the open-time snapshot.
    resumed.emitServerMessage({
      type: 'event',
      event: 'resync_required',
      data: { reason: 'durable_gap_truncated' },
    })

    expect(reconnectActions(resumed)).toHaveLength(1)
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
  })

  it('does not suppress a post-hello resync that follows a reconnect snapshot', async () => {
    mocks.channelStore.currentChannelId = 'channel-9'
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)
    first.emitServerMessage({
      type: 'event',
      event: 'hello',
      data: { connection_id: 'conn-abc' },
    })
    // The first open also refetched the current channel; isolate the reconnect.
    mocks.messageStore.fetchMessages.mockClear()

    first.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    const resumed = FakeWebSocket.instances[1]!

    // Reconnect open: one current-channel refetch and one snapshot request.
    openSocket(resumed)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(reconnectActions(resumed)).toHaveLength(1)

    // hello starts a new connection. A resync from now on is a live overflow,
    // not a resume failure, and must not be folded into the open-time snapshot.
    resumed.emitServerMessage({
      type: 'event',
      event: 'hello',
      data: { connection_id: 'conn-new' },
    })
    mocks.messageStore.fetchMessages.mockClear()

    resumed.emitServerMessage({
      type: 'event',
      event: 'resync_required',
      data: { reason: 'hub_lagged' },
    })

    // One additional refetch and one additional reconnect beyond the open ones.
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledTimes(1)
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(reconnectActions(resumed)).toHaveLength(2)
  })

  it('resets the resume sequence when hello announces a new connection id', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    first.emitServerMessage({
      type: 'event',
      event: 'hello',
      data: { connection_id: 'conn-abc' },
    })
    first.emitServerMessage({ type: 'event', event: 'ack', seq: 9, data: null })

    first.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(2)

    const resumed = FakeWebSocket.instances[1]!
    expect(resumed.url).toBe(`${wsBaseUrl()}?connection_id=conn-abc&sequence_number=9`)
    openSocket(resumed)

    // The server could not satisfy the resume request and starts a fresh
    // connection. The stale seq 9 from conn-abc must not be carried over.
    resumed.emitServerMessage({
      type: 'event',
      event: 'hello',
      data: { connection_id: 'conn-new' },
    })

    resumed.emitClose(1000, '')
    vi.advanceTimersByTime(reconnectDelay(1))
    expect(FakeWebSocket.instances).toHaveLength(3)
    expect(FakeWebSocket.instances[2]!.url).toBe(`${wsBaseUrl()}?connection_id=conn-new`)
  })

  it('sends typing, stop-typing, and presence commands as actions', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    ws.sendTyping('channel-1', 'root-1')
    ws.sendStopTyping('channel-1', 'root-1')
    ws.sendPresence('online')

    expect(sentFrames(sock)).toEqual([
      { action: 'user_typing', seq: 1, data: { channel_id: 'channel-1', parent_id: 'root-1' } },
      {
        action: 'user_typing_stop',
        seq: 2,
        data: { channel_id: 'channel-1', parent_id: 'root-1' },
      },
      { type: 'command', event: 'presence', data: { status: 'online' } },
    ])
  })

  it('applies initial_load channel unreads through the unread snapshot action', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    const channelUnreads = [
      { channel_id: 'ch-1', msg_count: 3, mention_count: 1 },
      { channel_id: 'ch-2', msg_count: 0, mention_count: 0 },
    ]

    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: { channel_unreads: channelUnreads },
    })

    expect(mocks.unreadStore.applySnapshot).toHaveBeenCalledTimes(1)
    expect(mocks.unreadStore.applySnapshot).toHaveBeenCalledWith(channelUnreads)
  })

  it('normalizes unread_counts_updated and forwards explicit mention_count without fetching', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    const channelId = 'AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA'
    const teamId = 'BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB'

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: channelId, team_id: teamId, unread_count: 3, mention_count: 2 },
    })

    expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenCalledWith({
      channel_id: channelId.toLowerCase(),
      team_id: teamId.toLowerCase(),
      unread_count: 3,
      mention_count: 2,
    })
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('refreshes authoritative mention counts when unread_counts_updated omits mention_count', async () => {
    mocks.unreadStore.channelUnreads['ch-1'] = 4
    mocks.v4ApiGet.mockResolvedValue({ data: { mention_count: 2 } })
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 4 },
    })
    for (let i = 0; i < 4; i++) await Promise.resolve()

    expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenCalledWith({
      channel_id: 'ch-1',
      team_id: 'team-1',
      unread_count: 4,
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-1/unread')
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledWith('ch-1', 2)
  })

  it('does not apply a refreshed mention count when the channel unread count is zero', async () => {
    mocks.unreadStore.channelUnreads['ch-1'] = 0
    mocks.v4ApiGet.mockResolvedValue({ data: { mention_count: 2 } })
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 4 },
    })
    for (let i = 0; i < 4; i++) await Promise.resolve()

    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-1/unread')
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('ignores a stale mention refresh after channel_viewed and fetches a fresh count', async () => {
    const first = deferred<{ data: { mention_count: number } }>()
    const second = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const data = { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 }
    sock.emitServerMessage({ type: 'event', event: 'unread_counts_updated', data })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    sock.emitServerMessage({
      type: 'event',
      event: 'channel_viewed',
      data: { channel_id: 'ch-1' },
    })
    expect(mocks.unreadStore.clearChannelUnread).toHaveBeenCalledWith('ch-1')

    mocks.unreadStore.channelUnreads['ch-1'] = 2
    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { ...data, unread_count: 2 },
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    first.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()

    second.resolve({ data: { mention_count: 4 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledTimes(1)
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledWith('ch-1', 4)
  })

  it('ignores a mention refresh dropped by disconnect and refreshes after reconnect', async () => {
    const first = deferred<{ data: { mention_count: number } }>()
    const second = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    const data = { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 }

    emitEvent(sock, 'unread_counts_updated', data)
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    ws.disconnect()
    ws.connect()
    const next = FakeWebSocket.instances[1]!
    openSocket(next)
    emitEvent(next, 'unread_counts_updated', data)
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    first.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()

    second.resolve({ data: { mention_count: 4 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledTimes(1)
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledWith('ch-1', 4)
  })

  it('ignores a stale mention refresh after a newer explicit mention_count', async () => {
    const pending = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValue(pending.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 },
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3, mention_count: 5 },
    })
    expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenLastCalledWith({
      channel_id: 'ch-1',
      team_id: 'team-1',
      unread_count: 3,
      mention_count: 5,
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    pending.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('treats malformed mention_count values as omitted and refreshes when unread > 0', async () => {
    mocks.v4ApiGet.mockResolvedValue({ data: { mention_count: 1 } })
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    const malformed: Array<[string, unknown]> = [
      ['null', null],
      ['bad string', 'bad'],
      ['numeric string', '2'],
      ['missing', undefined],
    ]
    let expectedGets = 0
    for (const [label, mention] of malformed) {
      mocks.v4ApiGet.mockClear()
      const data: Record<string, unknown> = {
        channel_id: 'ch-1',
        team_id: 'team-1',
        unread_count: 3,
      }
      if (label !== 'missing') data.mention_count = mention
      sock.emitServerMessage({ type: 'event', event: 'unread_counts_updated', data })
      const expected = { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 }
      expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenLastCalledWith(expected)
      expect(mocks.unreadStore.handleUnreadUpdate.mock.lastCall?.[0]).not.toHaveProperty(
        'mention_count'
      )
      expectedGets += 1
      expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)
      await flushMicrotasks()
    }
    expect(expectedGets).toBe(4)
  })

  it('accepts explicit zero mention_count without fetching', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 2, mention_count: 0 },
    })

    expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenCalledWith({
      channel_id: 'ch-1',
      team_id: 'team-1',
      unread_count: 2,
      mention_count: 0,
    })
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
  })

  it('does not coerce malformed refreshed mention_count values', async () => {
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    for (const mention of [null, '2', 'bad', Number.NaN]) {
      mocks.v4ApiGet.mockResolvedValueOnce({ data: { mention_count: mention } })
      sock.emitServerMessage({
        type: 'event',
        event: 'unread_counts_updated',
        data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 },
      })
      await flushMicrotasks()
    }

    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(4)
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('ignores an in-flight mention refresh after initial_load applies a snapshot', async () => {
    const pending = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValue(pending.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 },
    })
    const snapshot = [{ channel_id: 'ch-1', unread_count: 3, mention_count: 1 }]
    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: { channel_unreads: snapshot },
    })
    expect(mocks.unreadStore.applySnapshot).toHaveBeenCalledWith(snapshot)

    pending.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('ignores an in-flight mention refresh after post_unread is handled', async () => {
    const pending = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValue(pending.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 },
    })
    sock.emitServerMessage({
      type: 'event',
      event: 'post_unread',
      data: { channel_id: 'ch-1', team_id: 'team-1', msg_count: 3, mention_count: 1 },
    })
    expect(mocks.unreadStore.applyPostUnread).toHaveBeenCalled()

    pending.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('refreshes omitted or malformed initial_load mentions only for channels with unread counts', async () => {
    mocks.v4ApiGet.mockResolvedValue({ data: { mention_count: 2 } })
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    const snapshot = [
      { channel_id: 'ch-1', unread_count: 3 },
      { channel_id: 'ch-2', unread_count: 'bad', msg_count: 4, mention_count: 'bad' },
      { channel_id: 'ch-3', unread_count: 2, mention_count: 0 },
      { channel_id: 'ch-4', unread_count: 1, mention_count: 3 },
      { channel_id: 'ch-5', unread_count: 0 },
      { channel_id: 'bad id', unread_count: 5 },
    ]

    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: { channel_unreads: snapshot },
    })
    await flushMicrotasks()

    expect(mocks.unreadStore.applySnapshot).toHaveBeenCalledWith(snapshot)
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)
    expect(mocks.v4ApiGet).toHaveBeenNthCalledWith(1, '/channels/ch-1/unread')
    expect(mocks.v4ApiGet).toHaveBeenNthCalledWith(2, '/channels/ch-2/unread')
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledWith('ch-1', 2)
    expect(mocks.unreadStore.setChannelMentions).toHaveBeenCalledWith('ch-2', 2)
  })

  it('falls back to msg_count when unread_count is malformed and skips updates with no valid count', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    mocks.unreadStore.channelMentions['ch-1'] = 1

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: {
        channel_id: 'ch-1',
        team_id: 'team-1',
        unread_count: '3',
        msg_count: 5,
        mention_count: 2,
      },
    })
    expect(mocks.unreadStore.handleUnreadUpdate).toHaveBeenCalledWith({
      channel_id: 'ch-1',
      team_id: 'team-1',
      unread_count: 5,
      mention_count: 2,
    })

    mocks.unreadStore.handleUnreadUpdate.mockClear()
    mocks.v4ApiGet.mockClear()
    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: '3', mention_count: 0 },
    })
    expect(mocks.unreadStore.handleUnreadUpdate).not.toHaveBeenCalled()
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
    expect(mocks.unreadStore.channelUnreads['ch-1']).toBe(3)
    expect(mocks.unreadStore.channelMentions['ch-1']).toBe(1)
  })

  it('ignores a pending mention refresh after a store-only mutation bumps the mention version', async () => {
    const pending = deferred<{ data: { mention_count: number } }>()
    mocks.v4ApiGet.mockReturnValue(pending.promise)
    mocks.unreadStore.channelUnreads['ch-1'] = 3
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitServerMessage({
      type: 'event',
      event: 'unread_counts_updated',
      data: { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3 },
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    mocks.unreadStore.applyPostUnread({
      channel_id: 'ch-1',
      team_id: 'team-1',
      user_id: 'user-1',
      msg_count: 3,
      mention_count: 1,
      mention_count_root: 1,
      urgent_mention_count: 0,
      msg_count_root: 3,
      last_viewed_at: 0,
    })
    pending.resolve({ data: { mention_count: 9 } })
    await flushMicrotasks()
    expect(mocks.unreadStore.setChannelMentions).not.toHaveBeenCalled()
  })

  it('ignores malformed unread targets and normalizes channel_viewed clears', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    for (const channelId of ['', '__proto__', 'constructor', 'bad/id']) {
      sock.emitServerMessage({
        type: 'event',
        event: 'unread_counts_updated',
        data: { channel_id: channelId, team_id: 'team-1', unread_count: 2 },
      })
      sock.emitServerMessage({
        type: 'event',
        event: 'channel_viewed',
        data: { channel_id: channelId },
      })
    }
    sock.emitServerMessage({ type: 'event', event: 'channel_viewed', data: null })
    expect(mocks.unreadStore.handleUnreadUpdate).not.toHaveBeenCalled()
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
    expect(mocks.unreadStore.clearChannelUnread).not.toHaveBeenCalled()

    const channelId = 'AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA'
    sock.emitServerMessage({
      type: 'event',
      event: 'channel_viewed',
      data: { channel_id: channelId },
    })
    expect(mocks.unreadStore.clearChannelUnread).toHaveBeenCalledWith(channelId.toLowerCase())
  })

  it('hydrates channel_created through the authoritative v4 channel and membership endpoints', async () => {
    mocks.v4ApiGet.mockImplementation(async (url: string) => {
      if (url === '/channels/ch-1') return { data: channelPayload('ch-1') }
      if (url === '/channels/ch-1/members/me') {
        return { data: { channel_id: 'ch-1', user_id: 'user-1' } }
      }
      throw new Error(`unexpected ${url}`)
    })
    const sock = await connectSocket()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-1', team_id: 'team-1' })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-1')
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-1/members/me')
    expect(mocks.channelStore.addChannel).toHaveBeenCalledTimes(1)
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({
        id: 'ch-1',
        team_id: 'team-1',
        name: 'engineering',
        display_name: 'Engineering',
        channel_type: 'public',
        header: 'Header',
        purpose: 'Purpose',
        created_at: new Date(1700000000000).toISOString(),
        creator_id: 'user-9',
      })
    )
  })

  it('hydrates direct and group channels with empty or missing team_id', async () => {
    mocks.v4ApiGet.mockImplementation(async (url: string) => {
      if (url === '/channels/ch-dm') {
        return { data: channelPayload('ch-dm', { type: 'D', team_id: '' }) }
      }
      if (url === '/channels/ch-dm/members/me') return { data: { channel_id: 'ch-dm' } }
      if (url === '/channels/ch-group') {
        return { data: { id: 'ch-group', type: 'G', name: 'group' } }
      }
      if (url === '/channels/ch-group/members/me') {
        return { data: { channel_id: 'ch-group' } }
      }
      if (url === '/channels/ch-public-missing') {
        return { data: { id: 'ch-public-missing', type: 'O', name: 'public' } }
      }
      if (url === '/channels/ch-public-missing/members/me') {
        return { data: { channel_id: 'ch-public-missing' } }
      }
      throw new Error(`unexpected ${url}`)
    })
    const sock = await connectSocket()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-dm' })
    emitEvent(sock, 'channel_restored', { channel_id: 'ch-group' })
    emitEvent(sock, 'channel_created', { channel_id: 'ch-public-missing' })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-dm', team_id: '', channel_type: 'direct' })
    )
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-group', team_id: '', channel_type: 'group' })
    )
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-public-missing' })
    )
  })

  it('suppresses 403/404 channel hydration and degrades other failures without rejecting', async () => {
    mocks.v4ApiGet.mockImplementation(async (url: string) => {
      if (url === '/channels/ch-404') {
        throw Object.assign(new Error('forbidden'), { status: 403 })
      }
      if (url === '/channels/ch-404/members/me') {
        throw Object.assign(new Error('not found'), { status: 404 })
      }
      if (url === '/channels/ch-500') throw Object.assign(new Error('boom'), { status: 500 })
      if (url === '/channels/ch-500/members/me') return { data: { channel_id: 'ch-500' } }
      if (url === '/channels/ch-bad') return { data: channelPayload('ch-bad') }
      if (url === '/channels/ch-bad/members/me') return { data: null }
      if (url === '/channels/ch-malformed') return { data: channelPayload('ch-malformed') }
      if (url === '/channels/ch-malformed/members/me') return { data: {} }
      throw new Error(`unexpected ${url}`)
    })
    const sock = await connectSocket()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-404', team_id: 'team-1' })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()
    expect(log.warn).not.toHaveBeenCalled()
    expect(log.debug).toHaveBeenCalled()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-500', team_id: 'team-1' })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()
    expect(log.warn).toHaveBeenCalled()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-bad', team_id: 'team-1' })
    emitEvent(sock, 'channel_created', { channel_id: 'ch-malformed', team_id: 'team-1' })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()

    emitEvent(sock, 'channel_created', { channel_id: '__proto__', team_id: 'team-1' })
    emitEvent(sock, 'channel_created', null)
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(8)
  })

  it('coalesces concurrent channel hydration for duplicate lifecycle events', async () => {
    const channelDeferred = deferred<{ data: unknown }>()
    const membershipDeferred = deferred<{ data: unknown }>()
    mocks.v4ApiGet.mockImplementation((url: string) =>
      url.endsWith('/members/me') ? membershipDeferred.promise : channelDeferred.promise
    )
    const sock = await connectSocket()

    emitEvent(sock, 'channel_created', { channel_id: 'ch-dup', team_id: 'team-1' })
    emitEvent(sock, 'channel_created', { channel_id: 'ch-dup', team_id: 'team-1' })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    channelDeferred.resolve({ data: channelPayload('ch-dup') })
    membershipDeferred.resolve({ data: { channel_id: 'ch-dup' } })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).toHaveBeenCalledTimes(1)
  })

  it('ignores stale channel hydration after disconnect and hydrates fresh after reconnect', async () => {
    const oldChannel = deferred<{ data: unknown }>()
    const oldMember = deferred<{ data: unknown }>()
    const newChannel = deferred<{ data: unknown }>()
    const newMember = deferred<{ data: unknown }>()
    mocks.v4ApiGet
      .mockReturnValueOnce(oldChannel.promise)
      .mockReturnValueOnce(oldMember.promise)
      .mockReturnValueOnce(newChannel.promise)
      .mockReturnValueOnce(newMember.promise)
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    emitEvent(first, 'channel_created', { channel_id: 'ch-stale', team_id: 'team-1' })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    ws.disconnect()
    ws.connect()
    const second = FakeWebSocket.instances[1]!
    openSocket(second)
    emitEvent(second, 'channel_created', { channel_id: 'ch-stale', team_id: 'team-1' })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(4)

    oldChannel.resolve({ data: channelPayload('ch-stale') })
    oldMember.resolve({ data: { channel_id: 'ch-stale' } })
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()

    newChannel.resolve({ data: channelPayload('ch-stale') })
    newMember.resolve({ data: { channel_id: 'ch-stale' } })
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).toHaveBeenCalledTimes(1)
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-stale' })
    )
  })

  it('drops in-flight channel hydration after a terminal auth close', async () => {
    const channelRes = deferred<{ data: unknown }>()
    const memberRes = deferred<{ data: unknown }>()
    mocks.v4ApiGet.mockReturnValueOnce(channelRes.promise).mockReturnValueOnce(memberRes.promise)
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    emitEvent(sock, 'channel_created', { channel_id: 'ch-auth', team_id: 'team-1' })
    await flushMicrotasks()
    sock.emitClose(4001, 'Session revoked')
    expect(mocks.authStore.logout).toHaveBeenCalledWith('revoked')

    channelRes.resolve({ data: channelPayload('ch-auth') })
    memberRes.resolve({ data: { channel_id: 'ch-auth' } })
    await flushMicrotasks()
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()
  })

  it('normalizes stringified and object channel_updated payloads and updates existing channels safely', async () => {
    mocks.channelStore.channels = [
      { id: 'ch-upd', name: 'old-name', unreadCount: 4, mentionCount: 2 },
    ]
    const sock = await connectSocket()
    const mmChannel = channelPayload('ch-upd', {
      name: 'new-name',
      display_name: 'New Name',
      type: 'P',
    })

    emitEvent(sock, 'channel_updated', { channel: JSON.stringify(mmChannel) })
    expect(mocks.channelStore.updateChannel).toHaveBeenCalledWith(
      expect.objectContaining({
        id: 'ch-upd',
        team_id: 'team-1',
        name: 'new-name',
        display_name: 'New Name',
        channel_type: 'private',
        unreadCount: 4,
        mentionCount: 2,
      })
    )
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()

    mocks.channelStore.updateChannel.mockClear()
    emitEvent(sock, 'channel_updated', {
      channel: channelPayload('ch-upd', { display_name: 'Object Fallback' }),
    })
    expect(mocks.channelStore.updateChannel).toHaveBeenCalledWith(
      expect.objectContaining({ display_name: 'Object Fallback' })
    )

    mocks.channelStore.updateChannel.mockClear()
    mocks.channelStore.addChannel.mockClear()
    mocks.channelStore.channels = []
    emitEvent(sock, 'channel_updated', {
      channel: JSON.stringify(channelPayload('ch-unknown')),
    })
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-unknown' })
    )
    expect(mocks.channelStore.updateChannel).not.toHaveBeenCalled()

    mocks.channelStore.addChannel.mockClear()
    emitEvent(sock, 'channel_updated', { channel: '{not-json' })
    emitEvent(sock, 'channel_updated', { channel: { id: 'missing-team' } })
    emitEvent(sock, 'channel_updated', null)
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()
    expect(mocks.channelStore.updateChannel).not.toHaveBeenCalled()
  })

  it('normalizes direct and group channel_updated payloads with empty or missing team_id', async () => {
    const sock = await connectSocket()

    emitEvent(sock, 'channel_updated', {
      channel: JSON.stringify(channelPayload('ch-dm', { type: 'D', team_id: '' })),
    })
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-dm', channel_type: 'direct', team_id: '' })
    )

    mocks.channelStore.addChannel.mockClear()
    emitEvent(sock, 'channel_updated', {
      channel: JSON.stringify({ id: 'ch-group', type: 'G', name: 'group' }),
    })
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-group', channel_type: 'group', team_id: '' })
    )

    mocks.channelStore.addChannel.mockClear()
    emitEvent(sock, 'channel_updated', {
      channel: JSON.stringify({ id: 'ch-public-missing', type: 'O' }),
    })
    emitEvent(sock, 'channel_updated', {
      channel: JSON.stringify({ id: 'ch-dm-bad-team', type: 'D', team_id: 123 }),
    })
    expect(mocks.channelStore.addChannel).not.toHaveBeenCalled()
  })

  it('removes channels on channel_deleted and rehydrates membership before channel_restored', async () => {
    mocks.v4ApiGet.mockImplementation(async (url: string) => {
      if (url === '/channels/ch-restored') return { data: channelPayload('ch-restored') }
      if (url === '/channels/ch-restored/members/me') {
        return { data: { channel_id: 'ch-restored', user_id: 'user-1' } }
      }
      throw new Error(`unexpected ${url}`)
    })
    const sock = await connectSocket()

    emitEvent(sock, 'channel_deleted', {
      channel_id: 'ch-current',
      team_id: 'team-1',
      delete_at: 123,
    })
    expect(mocks.channelStore.removeChannel).toHaveBeenCalledWith('ch-current')
    expect(mocks.channelStore.removeChannel).toHaveBeenCalledTimes(1)
    expect(mocks.unreadStore.clearChannelUnread).toHaveBeenCalledWith('ch-current')

    emitEvent(sock, 'channel_deleted', { channel_id: 'ch-absent' })
    expect(mocks.channelStore.removeChannel).toHaveBeenCalledWith('ch-absent')
    expect(mocks.unreadStore.clearChannelUnread).toHaveBeenCalledWith('ch-absent')
    emitEvent(sock, 'channel_deleted', { channel_id: 'bad/id' })
    expect(mocks.channelStore.removeChannel).toHaveBeenCalledTimes(2)
    expect(mocks.unreadStore.clearChannelUnread).toHaveBeenCalledTimes(2)

    emitEvent(sock, 'channel_restored', { channel_id: 'ch-restored' })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-restored')
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-restored/members/me')
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-restored', display_name: 'Engineering' })
    )
  })

  it('hydrates user_added only when the added user is the authenticated user', async () => {
    mocks.v4ApiGet.mockImplementation(async (url: string) => {
      if (url === '/channels/ch-self') return { data: channelPayload('ch-self') }
      if (url === '/channels/ch-self/members/me') {
        return { data: { channel_id: 'ch-self', user_id: 'user-1' } }
      }
      throw new Error(`unexpected ${url}`)
    })
    const sock = await connectSocket()

    emitEvent(sock, 'user_added', {
      user_id: 'user-2',
      channel_id: 'ch-self',
      team_id: 'team-1',
    })
    emitEvent(sock, 'user_added', {
      user_id: 123,
      channel_id: 'ch-self',
      team_id: 'team-1',
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()

    emitEvent(sock, 'user_added', {
      user_id: 'user-1',
      channel_id: 'ch-self',
      team_id: 'team-1',
    })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/channels/ch-self')
    expect(mocks.channelStore.addChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'ch-self' })
    )
  })

  it('rejects malformed presence, status_change, and initial_load status entries', async () => {
    const sock = await connectSocket()

    for (const data of [
      { user_id: '', status: 'online' },
      { user_id: '   ', status: 'online' },
      { user_id: '__proto__', status: 'online' },
      { user_id: 'constructor', status: 'online' },
      { user_id: 123, status: 'online' },
      { user_id: 'user-2', status: 'bogus' },
      { user_id: 'user-2' },
      { user_id: 'user-2', status: 42 },
      null,
      [],
      'not-an-object',
    ]) {
      emitEvent(sock, 'user_presence', data)
      emitEvent(sock, 'status_change', data)
    }
    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: {
        statuses: [
          { user_id: '', status: 'online' },
          { user_id: 'user-2', status: 'invalid' },
          null,
          { user_id: '__proto__', status: 'away' },
        ],
      },
    })
    await flushMicrotasks()

    expect(mocks.presenceStore.updatePresenceFromEvent).not.toHaveBeenCalled()
    expect(mocks.applyUserStatusSnapshot).not.toHaveBeenCalled()
    expect(mocks.authStore.syncUserStatusSnapshot).not.toHaveBeenCalled()
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
  })

  it('syncs self presence snapshots from user_presence without custom status fields', async () => {
    const sock = await connectSocket()

    emitEvent(sock, 'user_presence', { user_id: 'user-1', status: 'Away' })

    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-1', 'away')
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-1',
      presence: 'away',
    })
    expect(mocks.authStore.syncUserStatusSnapshot).toHaveBeenCalledWith({ status: 'away' })
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
  })

  it('applies valid presence and status snapshots with manual and activity metadata', async () => {
    const sock = await connectSocket()

    emitEvent(sock, 'user_presence', {
      user_id: 'user-2',
      status: 'DND',
      manual: true,
      last_activity_at: 1700000000123,
    })
    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-2', 'dnd')
    expect(mocks.applyUserStatusSnapshot).not.toHaveBeenCalled()

    emitEvent(sock, 'status_change', {
      user_id: 'user-1',
      status: 'away',
      manual: true,
      last_activity_at: 1700000000456,
      text: 'Lunch',
      emoji: ':pizza:',
      expires_at: 1700000009999,
    })
    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-1', 'away')
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-1',
      presence: 'away',
      statusText: 'Lunch',
      statusEmoji: ':pizza:',
      statusExpiresAt: 1700000009999,
    })
    expect(mocks.authStore.syncUserStatusSnapshot).toHaveBeenCalledWith({
      status: 'away',
      text: 'Lunch',
      emoji: ':pizza:',
      expiresAt: 1700000009999,
    })

    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: {
        statuses: [
          {
            user_id: 'user-2',
            status: 'offline',
            manual: false,
            last_activity_at: 1700000000789,
            text: null,
            emoji: null,
            expires_at: null,
          },
        ],
      },
    })
    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-2', 'offline')
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-2',
      presence: 'offline',
    })
    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
  })

  it('preserves cached custom status for ambiguous presence-only updates and reconciles authoritatively', async () => {
    const cached = { text: 'In focus', emoji: ':headphones:', expiresAt: null }
    const userDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue(cached)
    mocks.parseV4UserCustomStatus.mockReturnValue({ ...cached })
    mocks.v4ApiGet.mockReturnValue(userDeferred.promise)
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'dnd',
      manual: true,
      last_activity_at: 1700000000001,
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()

    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-2', 'dnd')
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-2',
      presence: 'dnd',
    })
    expect(mocks.applyUserStatusSnapshot).not.toHaveBeenCalledWith(
      expect.objectContaining({ statusText: null })
    )
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/users/user-2')

    userDeferred.resolve({
      data: {
        id: 'user-2',
        props: { customStatus: '{"text":"In focus","emoji":":headphones:"}' },
      },
    })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.parseV4UserCustomStatus).toHaveBeenCalledWith(
      expect.objectContaining({ id: 'user-2' })
    )
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: 'In focus',
      statusEmoji: ':headphones:',
      statusExpiresAt: null,
    })
  })

  it('clears cached custom status only when the authoritative customStatus is empty', async () => {
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Old', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: null, emoji: null, expiresAt: null })
    mocks.v4ApiGet.mockResolvedValue({ data: { id: 'user-2', props: { customStatus: '{}' } } })
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: null,
      statusEmoji: null,
      statusExpiresAt: null,
    })
  })

  it('does not reconcile ambiguous status when no cached custom status exists', async () => {
    mocks.getCachedCustomStatus.mockReturnValue(null)
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'online',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()

    expect(mocks.v4ApiGet).not.toHaveBeenCalled()
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-2',
      presence: 'online',
    })
  })

  it('ignores malformed or failed authoritative custom status reconciles without clearing cached status', async () => {
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Keep', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue(null)
    mocks.v4ApiGet.mockResolvedValueOnce({ data: { id: 'user-2', props: 'not-json' } })
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-2',
      presence: 'away',
    })
    expect(log.warn).toHaveBeenCalled()

    mocks.applyUserStatusSnapshot.mockClear()
    mocks.v4ApiGet.mockRejectedValueOnce(Object.assign(new Error('boom'), { status: 500 }))
    emitEvent(sock, 'status_change', {
      user_id: 'user-3',
      status: 'dnd',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    await flushMicrotasks()
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-3',
      presence: 'dnd',
    })
  })

  it('ignores a stale custom status reconcile after a newer explicit custom status event', async () => {
    const userDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Old', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: 'Stale', emoji: null, expiresAt: null })
    mocks.v4ApiGet.mockReturnValue(userDeferred.promise)
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'online',
      text: null,
      emoji: null,
      expires_at: null,
    })
    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'dnd',
      text: 'New status',
      emoji: ':new:',
      expires_at: null,
    })
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      presence: 'dnd',
      statusText: 'New status',
      statusEmoji: ':new:',
      statusExpiresAt: null,
    })

    userDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Stale"}' } } })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)
    expect(mocks.parseV4UserCustomStatus).not.toHaveBeenCalled()
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith(
      expect.objectContaining({ statusText: 'New status', statusEmoji: ':new:' })
    )
  })

  it('does not invalidate an in-flight reconcile for malformed status events', async () => {
    const userDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Cached', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({
      text: 'Still here',
      emoji: null,
      expiresAt: null,
    })
    mocks.v4ApiGet.mockReturnValue(userDeferred.promise)
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    emitEvent(sock, 'status_change', { user_id: 'user-2', status: 'bogus' })
    emitEvent(sock, 'status_change', { status: 'dnd' })
    userDeferred.resolve({
      data: { id: 'user-2', props: { customStatus: '{"text":"Still here"}' } },
    })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.parseV4UserCustomStatus).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: 'Still here',
      statusEmoji: null,
      statusExpiresAt: null,
    })
  })

  it('ignores a stale custom status reconcile when newer ambiguous updates arrive and reconciles once', async () => {
    const oldDeferred = deferred<{ data: unknown }>()
    const freshDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Old', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: null, emoji: null, expiresAt: null })
    mocks.v4ApiGet
      .mockReturnValueOnce(oldDeferred.promise)
      .mockReturnValueOnce(freshDeferred.promise)
    const sock = await connectSocket()

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    emitEvent(sock, 'status_change', {
      user_id: 'user-2',
      status: 'online',
      text: null,
      emoji: null,
      expires_at: null,
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    oldDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Stale"}' } } })
    await flushMicrotasks()
    expect(mocks.parseV4UserCustomStatus).not.toHaveBeenCalled()
    expect(mocks.applyUserStatusSnapshot).not.toHaveBeenCalledWith(
      expect.objectContaining({ statusText: 'Stale' })
    )
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    freshDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{}' } } })
    await flushMicrotasks()
    expect(mocks.parseV4UserCustomStatus).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: null,
      statusEmoji: null,
      statusExpiresAt: null,
    })
  })

  it('ignores stale custom status reconciles after disconnect and reconciles fresh after reconnect', async () => {
    const oldDeferred = deferred<{ data: unknown }>()
    const freshDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Cached', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: 'Fresh', emoji: null, expiresAt: null })
    mocks.v4ApiGet
      .mockReturnValueOnce(oldDeferred.promise)
      .mockReturnValueOnce(freshDeferred.promise)
    const ws = await useFreshWebSocket()
    ws.connect()
    const first = FakeWebSocket.instances[0]!
    openSocket(first)

    emitEvent(first, 'status_change', {
      user_id: 'user-2',
      status: 'away',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/users/user-2')

    ws.disconnect()
    ws.connect()
    const second = FakeWebSocket.instances[1]!
    openSocket(second)
    emitEvent(second, 'status_change', {
      user_id: 'user-2',
      status: 'dnd',
      text: null,
      emoji: null,
      expires_at: null,
    })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    oldDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Stale"}' } } })
    await flushMicrotasks()
    expect(mocks.parseV4UserCustomStatus).not.toHaveBeenCalled()

    freshDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Fresh"}' } } })
    await flushMicrotasks()
    expect(mocks.parseV4UserCustomStatus).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: 'Fresh',
      statusEmoji: null,
      statusExpiresAt: null,
    })
  })

  it('coalesces concurrent ambiguous status updates into one follow-up reconcile', async () => {
    const firstDeferred = deferred<{ data: unknown }>()
    const secondDeferred = deferred<{ data: unknown }>()
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Busy', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: 'Busy', emoji: null, expiresAt: null })
    mocks.v4ApiGet
      .mockReturnValueOnce(firstDeferred.promise)
      .mockReturnValueOnce(secondDeferred.promise)
    const sock = await connectSocket()

    for (const status of ['away', 'dnd', 'online']) {
      emitEvent(sock, 'status_change', {
        user_id: 'user-2',
        status,
        text: null,
        emoji: null,
        expires_at: null,
      })
    }
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(1)

    firstDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Busy"}' } } })
    await flushMicrotasks()
    expect(mocks.parseV4UserCustomStatus).not.toHaveBeenCalled()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)

    secondDeferred.resolve({ data: { id: 'user-2', props: { customStatus: '{"text":"Busy"}' } } })
    await flushMicrotasks()
    expect(mocks.v4ApiGet).toHaveBeenCalledTimes(2)
    expect(mocks.parseV4UserCustomStatus).toHaveBeenCalledTimes(1)
    expect(mocks.applyUserStatusSnapshot).toHaveBeenLastCalledWith({
      userId: 'user-2',
      statusText: 'Busy',
      statusEmoji: null,
      statusExpiresAt: null,
    })
  })
  it('reconciles ambiguous initial_load statuses when a custom status is cached', async () => {
    mocks.getCachedCustomStatus.mockReturnValue({ text: 'Cached', emoji: null, expiresAt: null })
    mocks.parseV4UserCustomStatus.mockReturnValue({ text: 'Cached', emoji: null, expiresAt: null })
    mocks.v4ApiGet.mockResolvedValue({ data: { id: 'user-3', props: { customStatus: '{}' } } })
    const sock = await connectSocket()

    sock.emitServerMessage({
      type: 'event',
      event: 'initial_load',
      data: {
        statuses: [
          {
            user_id: 'user-3',
            status: 'away',
            manual: true,
            last_activity_at: 1700000000000,
            text: null,
            emoji: null,
            expires_at: null,
          },
        ],
      },
    })
    await flushMicrotasks()
    await flushMicrotasks()

    expect(mocks.presenceStore.updatePresenceFromEvent).toHaveBeenCalledWith('user-3', 'away')
    expect(mocks.applyUserStatusSnapshot).toHaveBeenCalledWith({
      userId: 'user-3',
      presence: 'away',
    })
    expect(mocks.v4ApiGet).toHaveBeenCalledWith('/users/user-3')
  })
})
