// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  authStore: {
    token: 'test-token',
    user: { id: 'user-1', username: 'alice', avatar_url: '/alice.png' },
    logout: vi.fn(),
    logoutAllInFlight: false,
    syncUserStatusSnapshot: vi.fn(),
  },
  messageStore: {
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
  },
  presenceStore: {
    addTypingUser: vi.fn(),
    removeTypingUser: vi.fn(),
    updatePresenceFromEvent: vi.fn(),
  },
  unreadStore: {
    handleUnreadUpdate: vi.fn(),
    applyPostUnread: vi.fn(),
    channelUnreads: {} as Record<string, number>,
    channelMentions: {} as Record<string, number>,
  },
  channelStore: {
    addChannel: vi.fn(),
    currentChannelId: null as string | null,
    channels: [] as Array<{ id: string; name: string }>,
  },
  activityStore: {
    addActivity: vi.fn(),
    markActivityRead: vi.fn(),
    markAllActivitiesRead: vi.fn(),
    filter: null as string | null,
  },
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), register: vi.fn() },
  postsApiCreate: vi.fn(),
  postToMessage: vi.fn(),
}))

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
vi.mock('@/features/unreads/stores/unreadStore', () => ({
  useUnreadStore: () => mocks.unreadStore,
}))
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
vi.mock('./useUserSummary', () => ({
  applyUserStatusSnapshot: vi.fn(),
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

  open() {
    this.readyState = FakeWebSocket.OPEN
    this.onopen?.()
  }

  emitClose(code = 1000, reason = '') {
    this.readyState = FakeWebSocket.CLOSED
    this.onclose?.({ code, reason })
  }
}

function wsBaseUrl() {
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${protocol}//${window.location.host}/api/v4/websocket`
}

async function useFreshWebSocket() {
  const mod = await import('./useWebSocket')
  return mod.useWebSocket()
}

function openSocket(sock: FakeWebSocket) {
  sock.open()
}

describe('useWebSocket terminal auth close handling', () => {
  beforeEach(() => {
    vi.resetModules()
    vi.useFakeTimers()
    vi.clearAllMocks()
    vi.restoreAllMocks()
    vi.spyOn(Math, 'random').mockReturnValue(0.5)

    FakeWebSocket.instances = []
    vi.stubGlobal('WebSocket', FakeWebSocket)

    mocks.authStore.token = 'test-token'
    mocks.authStore.user = { id: 'user-1', username: 'alice', avatar_url: '/alice.png' }
    mocks.authStore.logout.mockResolvedValue(undefined)
    mocks.authStore.logoutAllInFlight = false
    mocks.channelStore.currentChannelId = null
    mocks.channelStore.channels = []
    mocks.activityStore.filter = null
    mocks.messageStore.messagesByChannel = {}
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it.each([
    [4001, 'Session revoked', 'revoked'],
    [4002, 'Account deactivated', 'deactivated'],
    [4003, 'Token version changed', 'token_changed'],
  ] as const)(
    'handles terminal auth close %i (%s) as %s without reconnecting',
    async (code, reason, expectedReason) => {
      const ws = await useFreshWebSocket()
      ws.connect()
      const sock = FakeWebSocket.instances[0]!
      openSocket(sock)

      sock.emitClose(code, reason)

      expect(mocks.authStore.logout).toHaveBeenCalledTimes(1)
      expect(mocks.authStore.logout).toHaveBeenCalledWith(expectedReason)
      expect(vi.getTimerCount()).toBe(0)
      vi.advanceTimersByTime(120_000)
      expect(FakeWebSocket.instances).toHaveLength(1)
      expect(ws.reconnectAttempt.value).toBe(0)
      // The token is passed as a WebSocket subprotocol, never in the URL.
      expect(sock.url).toBe(wsBaseUrl())
      expect(sock.url).not.toContain('test-token')
      expect(sock.protocols).toEqual(['test-token'])
    }
  )

  it.each([
    [4003, 'Token version changed', 'logout_all'],
    [4001, 'Session revoked', 'revoked'],
    [4002, 'Account deactivated', 'deactivated'],
  ] as const)(
    'coordinates terminal auth close %i during logoutAllDevices as %s',
    async (code, reason, expectedReason) => {
      const ws = await useFreshWebSocket()
      ws.connect()
      const sock = FakeWebSocket.instances[0]!
      openSocket(sock)
      mocks.authStore.logoutAllInFlight = true
      sock.emitClose(code, reason)
      expect(mocks.authStore.logout).toHaveBeenCalledTimes(1)
      expect(mocks.authStore.logout).toHaveBeenCalledWith(expectedReason)
      expect(vi.getTimerCount()).toBe(0)
      vi.advanceTimersByTime(120_000)
      expect(FakeWebSocket.instances).toHaveLength(1)
    }
  )

  it.each([
    ['Session revoked', 'revoked'],
    ['Account deactivated', 'deactivated'],
    ['Token version changed', 'token_changed'],
  ] as const)(
    'classifies a policy close reason %s as %s without a terminal close code',
    async (reason, expectedReason) => {
      const ws = await useFreshWebSocket()
      ws.connect()
      const sock = FakeWebSocket.instances[0]!
      openSocket(sock)

      sock.emitClose(1008, reason)

      expect(mocks.authStore.logout).toHaveBeenCalledWith(expectedReason)
      expect(vi.getTimerCount()).toBe(0)
      vi.advanceTimersByTime(120_000)
      expect(FakeWebSocket.instances).toHaveLength(1)
      expect(ws.connectionStatus.value).toBe('reconnecting')
    }
  )

  it('treats a 1008 policy close with token expiry as expired and ends the session', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    sock.emitClose(1008, 'Authentication token expired')

    expect(mocks.authStore.logout).toHaveBeenCalledWith('expired')
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('does not log out again when the auth token is already gone at terminal close', async () => {
    const ws = await useFreshWebSocket()
    ws.connect()
    const sock = FakeWebSocket.instances[0]!
    openSocket(sock)

    mocks.authStore.token = ''
    sock.emitClose(4001, 'Session revoked')

    expect(mocks.authStore.logout).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(120_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
  })
})
