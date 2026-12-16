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
    retryPendingMessages: vi.fn(),
    offline: false,
    setNetworkOffline: vi.fn(),
    isClientOffline: vi.fn(),
    messagesByChannel: {} as Record<string, Array<Record<string, unknown>>>,
    repliesByThread: {} as Record<string, Array<Record<string, unknown>>>,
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
  postToMessage: vi.fn((post: Record<string, unknown>) => ({
    id: post.id,
    channelId: post.channel_id,
    content: post.message,
    status: 'delivered',
  })),
  randomUUID: vi.fn(() => 'client-msg-1'),
}))

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('../features/auth/stores/authStore', () => ({ useAuthStore: () => mocks.authStore }))
vi.mock('@/features/messages/stores/messageStore', () => ({
  useMessageStore: () => mocks.messageStore,
  postToMessage: (post: unknown) => mocks.postToMessage(post as Record<string, unknown>),
}))
vi.mock('../features/presence', () => ({ usePresenceStore: () => mocks.presenceStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => ({
  useUnreadStore: () => mocks.unreadStore,
}))
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => mocks.channelStore,
}))
vi.mock('@/features/activity/stores/activityStore', () => ({
  useActivityStore: () => mocks.activityStore,
}))
vi.mock('./useToast', () => ({ useToast: () => mocks.toast }))
vi.mock('../api/posts', () => ({ postsApi: { create: mocks.postsApiCreate } }))
vi.mock('./useUserSummary', () => ({ applyUserStatusSnapshot: vi.fn() }))

class FakeWebSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3
  static instances: FakeWebSocket[] = []
  url: string
  protocols: string[] | undefined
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
  send() {}
  close() {
    this.readyState = FakeWebSocket.CLOSED
  }
  open() {
    this.readyState = FakeWebSocket.OPEN
    this.onopen?.()
  }
  emitClose(code = 1006, reason = '') {
    this.readyState = FakeWebSocket.CLOSED
    this.onclose?.({ code, reason })
  }
}

function lastSocket() {
  return FakeWebSocket.instances[FakeWebSocket.instances.length - 1]!
}

function setOnLine(value: boolean) {
  Object.defineProperty(window.navigator, 'onLine', { configurable: true, value })
}

let activeWebSocket: { disconnect: () => void } | null = null

async function freshWebSocket() {
  const mod = await import('./useWebSocket')
  activeWebSocket = mod.useWebSocket()
  return activeWebSocket as ReturnType<typeof mod.useWebSocket>
}

describe('useWebSocket browser network resilience', () => {
  beforeEach(() => {
    vi.resetModules()
    vi.clearAllMocks()
    vi.useFakeTimers()
    FakeWebSocket.instances = []
    setOnLine(true)
    vi.stubGlobal('WebSocket', FakeWebSocket)
    vi.stubGlobal('crypto', { randomUUID: mocks.randomUUID })
    mocks.authStore.token = 'test-token'
    mocks.channelStore.currentChannelId = null
    mocks.messageStore.messagesByChannel = {}
    mocks.messageStore.offline = false
    mocks.messageStore.setNetworkOffline.mockImplementation((value: boolean) => {
      mocks.messageStore.offline = value
    })
    mocks.messageStore.isClientOffline.mockImplementation(
      () => mocks.messageStore.offline || window.navigator.onLine === false
    )
    mocks.messageStore.addOptimisticMessage.mockImplementation(msg => {
      const channelId = msg.channelId as string
      const list = (mocks.messageStore.messagesByChannel[channelId] ??= [])
      list.push(msg)
    })
  })

  afterEach(() => {
    activeWebSocket?.disconnect()
    activeWebSocket = null
    vi.unstubAllGlobals()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('reflects offline state and queues sends until back online', async () => {
    const ws = await freshWebSocket()
    ws.connect()
    lastSocket().open()
    expect(ws.connectionStatus.value).toBe('connected')

    setOnLine(false)
    window.dispatchEvent(new Event('offline'))

    expect(ws.connectionStatus.value).toBe('offline')
    expect(ws.isOnline.value).toBe(false)

    await ws.sendMessage('channel-1', 'queued while offline')

    expect(mocks.postsApiCreate).not.toHaveBeenCalled()
    expect(mocks.messageStore.addOptimisticMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        clientMsgId: 'client-msg-1',
        status: 'queued',
        pendingFileIds: [],
      })
    )
    expect(mocks.messageStore.messagesByChannel['channel-1']?.[0]).toMatchObject({
      status: 'queued',
      clientMsgId: 'client-msg-1',
    })

    setOnLine(true)
    window.dispatchEvent(new Event('online'))

    expect(ws.connectionStatus.value).toBe('connected')
    expect(ws.isOnline.value).toBe(true)
    expect(mocks.messageStore.retryPendingMessages).toHaveBeenCalled()
  })

  it('reconnects and retries pending messages when coming back online after a close', async () => {
    const ws = await freshWebSocket()
    ws.connect()
    const first = lastSocket()
    first.open()
    mocks.channelStore.currentChannelId = 'channel-1'

    setOnLine(false)
    window.dispatchEvent(new Event('offline'))
    first.emitClose()
    expect(ws.connectionStatus.value).toBe('offline')

    vi.advanceTimersByTime(60000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(ws.connectionStatus.value).toBe('offline')

    setOnLine(true)
    window.dispatchEvent(new Event('online'))

    expect(ws.connectionStatus.value).toBe('reconnecting')
    expect(FakeWebSocket.instances).toHaveLength(2)
    lastSocket().open()

    expect(ws.connectionStatus.value).toBe('connected')
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-1')
    expect(mocks.messageStore.retryPendingMessages).toHaveBeenCalled()
  })

  it('refreshes the current channel and retries pending sends on visibilitychange', async () => {
    const ws = await freshWebSocket()
    ws.connect()
    lastSocket().open()
    mocks.channelStore.currentChannelId = 'channel-9'
    mocks.messageStore.fetchMessages.mockClear()
    mocks.messageStore.retryPendingMessages.mockClear()

    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' })
    document.dispatchEvent(new Event('visibilitychange'))
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(mocks.messageStore.retryPendingMessages).not.toHaveBeenCalled()

    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' })
    document.dispatchEvent(new Event('visibilitychange'))

    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-9')
    expect(mocks.messageStore.retryPendingMessages).toHaveBeenCalled()
  })

  it('skips refetch, reconnect, and retries on visibilitychange while E2E reconnect is suspended', async () => {
    const ws = await freshWebSocket()
    const { setE2EReconnectSuspended } = await import('./useWebSocket')
    ws.connect()
    lastSocket().open()
    mocks.channelStore.currentChannelId = 'channel-suspended'
    setE2EReconnectSuspended(true)
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' })
    mocks.messageStore.fetchMessages.mockClear()
    mocks.messageStore.retryPendingMessages.mockClear()
    document.dispatchEvent(new Event('visibilitychange'))
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(mocks.messageStore.retryPendingMessages).not.toHaveBeenCalled()

    lastSocket().emitClose()
    document.dispatchEvent(new Event('visibilitychange'))
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(mocks.messageStore.retryPendingMessages).not.toHaveBeenCalled()
  })

  it('skips refetch, reconnect, and retries on online while E2E reconnect is suspended', async () => {
    const ws = await freshWebSocket()
    const { setE2EReconnectSuspended } = await import('./useWebSocket')
    ws.connect()
    lastSocket().open()
    mocks.channelStore.currentChannelId = 'channel-online'
    setE2EReconnectSuspended(true)
    mocks.messageStore.fetchMessages.mockClear()
    mocks.messageStore.retryPendingMessages.mockClear()

    setOnLine(false)
    window.dispatchEvent(new Event('offline'))
    setOnLine(true)
    window.dispatchEvent(new Event('online'))

    expect(ws.connectionStatus.value).toBe('connected')
    expect(ws.isOnline.value).toBe(true)
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(mocks.messageStore.retryPendingMessages).not.toHaveBeenCalled()

    lastSocket().emitClose()
    setOnLine(false)
    window.dispatchEvent(new Event('offline'))
    setOnLine(true)
    window.dispatchEvent(new Event('online'))

    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(mocks.messageStore.fetchMessages).not.toHaveBeenCalled()
    expect(mocks.messageStore.retryPendingMessages).not.toHaveBeenCalled()
  })

  it('resyncs online state on connect after offline disconnect and retries queued sends', async () => {
    const ws = await freshWebSocket()
    ws.connect()
    lastSocket().open()
    mocks.channelStore.currentChannelId = 'channel-regression'

    setOnLine(false)
    window.dispatchEvent(new Event('offline'))
    expect(ws.isOnline.value).toBe(false)
    ws.disconnect()
    expect(ws.connectionStatus.value).toBe('offline')

    setOnLine(true)
    mocks.messageStore.setNetworkOffline.mockClear()
    mocks.messageStore.retryPendingMessages.mockClear()
    ws.connect()

    expect(ws.isOnline.value).toBe(true)
    expect(mocks.messageStore.setNetworkOffline).toHaveBeenCalledWith(false)
    expect(FakeWebSocket.instances).toHaveLength(2)
    lastSocket().open()

    expect(ws.connectionStatus.value).toBe('connected')
    expect(mocks.messageStore.fetchMessages).toHaveBeenCalledWith('channel-regression')
    expect(mocks.messageStore.retryPendingMessages).toHaveBeenCalled()
  })

  it('stays offline without opening a socket when navigator is offline on connect', async () => {
    setOnLine(false)
    const ws = await freshWebSocket()
    ws.connect()

    expect(ws.isOnline.value).toBe(false)
    expect(ws.connectionStatus.value).toBe('offline')
    expect(FakeWebSocket.instances).toHaveLength(0)
    expect(mocks.messageStore.setNetworkOffline).toHaveBeenCalledWith(true)

    await ws.sendMessage('channel-1', 'still offline')
    expect(mocks.postsApiCreate).not.toHaveBeenCalled()
    expect(mocks.messageStore.messagesByChannel['channel-1']?.[0]).toMatchObject({
      status: 'queued',
    })
  })

  it('marks a failed REST send as queued when the browser went offline mid-send', async () => {
    const ws = await freshWebSocket()
    let rejectCreate!: (error: unknown) => void
    mocks.postsApiCreate.mockImplementation(
      () =>
        new Promise((_resolve, reject) => {
          rejectCreate = reject
        })
    )

    const pending = ws.sendMessage('channel-1', 'mid-flight failure')
    setOnLine(false)
    window.dispatchEvent(new Event('offline'))
    rejectCreate(new Error('network down'))
    await pending

    expect(mocks.messageStore.messagesByChannel['channel-1']?.[0]).toMatchObject({
      id: 'client-msg-1',
      status: 'queued',
    })
  })

  it('removes browser network listeners on disconnect', async () => {
    const ws = await freshWebSocket()
    ws.connect()
    lastSocket().open()
    ws.disconnect()
    const statusAfterDisconnect = ws.connectionStatus.value
    mocks.messageStore.setNetworkOffline.mockClear()

    window.dispatchEvent(new Event('offline'))

    expect(ws.connectionStatus.value).toBe(statusAfterDisconnect)
    expect(mocks.messageStore.setNetworkOffline).not.toHaveBeenCalled()
  })
})
