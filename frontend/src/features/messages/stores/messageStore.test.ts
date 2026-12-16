import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useMessageStore } from '@/features/messages/stores/messageStore'
import type { Message } from '@/features/messages/stores/messageStore'
import { useUnreadStore } from '@/features/unreads/stores/unreadStore'

const postsApiMock = vi.hoisted(() => ({
  list: vi.fn(),
  create: vi.fn(),
  getThread: vi.fn(),
}))

vi.mock('../../../api/posts', () => ({ postsApi: postsApiMock }))

function buildMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: overrides.id || 'post-1',
    channelId: overrides.channelId || 'channel-1',
    userId: overrides.userId || 'user-1',
    username: overrides.username || 'alice',
    content: overrides.content || 'hello',
    timestamp: overrides.timestamp || new Date().toISOString(),
    reactions: overrides.reactions || [],
    isPinned: overrides.isPinned ?? false,
    isSaved: overrides.isSaved ?? false,
    seq: overrides.seq ?? 0,
    ...overrides,
  }
}

function buildPost(overrides: Record<string, unknown> = {}) {
  return {
    id: 'post-1',
    channel_id: 'channel-1',
    user_id: 'user-1',
    username: 'alice',
    message: 'hello',
    created_at: '2026-01-01T00:00:00.000Z',
    updated_at: '2026-01-01T00:00:00.000Z',
    is_pinned: false,
    seq: 1,
    ...overrides,
  } as never
}

describe('message reaction normalization', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  it('merges websocket alias reactions into the same top-level reaction bucket', () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        reactions: [
          {
            emoji: '👍',
            apiKey: '+1',
            count: 1,
            users: ['user-a'],
          },
        ],
      }),
    ]

    store.handleReactionAdded({
      post_id: 'post-1',
      user_id: 'user-b',
      emoji_name: 'thumbsup',
    })

    const reactions = store.messagesByChannel['channel-1']?.[0]?.reactions || []
    expect(reactions).toHaveLength(1)
    expect(reactions[0]?.emoji).toBe('👍')
    expect(reactions[0]?.users).toEqual(['user-a', 'user-b'])
    expect(reactions[0]?.count).toBe(2)
  })

  it('removes alias reactions from loaded thread replies without leaving stale buckets', () => {
    const store = useMessageStore()
    store.repliesByThread['root-1'] = [
      buildMessage({
        id: 'reply-1',
        rootId: 'root-1',
        reactions: [
          {
            emoji: '👍',
            apiKey: '+1',
            count: 1,
            users: ['user-a'],
          },
        ],
      }),
    ]

    store.handleReactionRemoved({
      post_id: 'reply-1',
      user_id: 'user-a',
      emoji_name: ':+1:',
    })

    const reactions = store.repliesByThread['root-1']?.[0]?.reactions || []
    expect(reactions).toEqual([])
  })
})

describe('message send resilience', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    setActivePinia(createPinia())
  })

  it('preserves pending messages across refetch and reconciles server echo by client_msg_id', async () => {
    const store = useMessageStore()
    const unreadStore = useUnreadStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({ id: 'post-1', status: 'delivered' }),
      buildMessage({
        id: 'client-echo',
        clientMsgId: 'client-echo',
        content: 'echo',
        status: 'sending',
      }),
      buildMessage({
        id: 'client-fail',
        clientMsgId: 'client-fail',
        content: 'failed locally',
        status: 'failed',
      }),
      buildMessage({
        id: 'client-queue',
        clientMsgId: 'client-queue',
        content: 'queued offline',
        status: 'queued',
      }),
    ]
    postsApiMock.list.mockResolvedValue({
      data: {
        messages: [
          buildPost({ id: 'server-echo', message: 'echo', client_msg_id: 'client-echo', seq: 3 }),
          buildPost({ id: 'post-new', message: 'new', seq: 2 }),
        ],
        read_state: { last_read_message_id: 3, first_unread_message_id: null },
      },
    })

    await store.fetchMessages('channel-1')

    const messages = store.messagesByChannel['channel-1'] || []
    expect(messages.map(message => message.id)).toEqual([
      'post-new',
      'server-echo',
      'client-fail',
      'client-queue',
    ])
    expect(messages.find(message => message.id === 'client-echo')).toBeUndefined()
    expect(messages.find(message => message.id === 'client-fail')?.status).toBe('failed')
    expect(messages.find(message => message.id === 'client-queue')?.status).toBe('queued')
    expect(unreadStore.getChannelReadStateValue('channel-1')).toEqual({
      last_read_message_id: 3,
      first_unread_message_id: null,
    })
  })

  it('keeps pending messages across clearChannel and dedupes websocket echoes', () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({ id: 'delivered-1', status: 'delivered' }),
      buildMessage({
        id: 'client-fail',
        clientMsgId: 'client-fail',
        content: 'failed locally',
        status: 'failed',
      }),
    ]

    store.clearChannel('channel-1')
    expect(store.messagesByChannel['channel-1']?.map(message => message.id)).toEqual([
      'client-fail',
    ])

    store.handleNewMessage(
      buildPost({
        id: 'server-fail',
        message: 'failed locally',
        client_msg_id: 'client-fail',
        seq: 4,
      })
    )

    const messages = store.messagesByChannel['channel-1'] || []
    expect(messages).toHaveLength(1)
    expect(messages[0]).toMatchObject({
      id: 'server-fail',
      clientMsgId: 'client-fail',
      status: 'delivered',
    })
  })

  it('retries with the same client_msg_id and reconciles without duplicates', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      {
        ...buildMessage({ id: 'client-1', clientMsgId: 'client-1', content: 'retry me' }),
        status: 'failed',
        pendingFileIds: ['file-1'],
      },
    ]
    postsApiMock.create.mockResolvedValue({
      data: buildPost({ id: 'server-1', message: 'retry me', client_msg_id: 'client-1' }),
    })

    await store.retryMessage('client-1')

    expect(postsApiMock.create).toHaveBeenCalledWith({
      channel_id: 'channel-1',
      message: 'retry me',
      root_post_id: undefined,
      file_ids: ['file-1'],
      client_msg_id: 'client-1',
    })
    const messages = store.messagesByChannel['channel-1'] || []
    expect(messages).toHaveLength(1)
    expect(messages[0]).toMatchObject({ id: 'server-1', status: 'delivered' })
  })

  it('avoids duplicate concurrent retries and skips retries while offline', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'client-1',
        clientMsgId: 'client-1',
        content: 'retry me',
        status: 'failed',
      }),
    ]
    let resolveCreate!: (value: { data: unknown }) => void
    postsApiMock.create.mockImplementation(
      () =>
        new Promise(resolve => {
          resolveCreate = resolve
        })
    )

    const first = store.retryMessage('client-1')
    const second = store.retryMessage('client-1')
    await Promise.resolve()
    expect(postsApiMock.create).toHaveBeenCalledTimes(1)
    resolveCreate({
      data: buildPost({ id: 'server-1', message: 'retry me', client_msg_id: 'client-1' }),
    })
    await Promise.all([first, second])

    const originalOnLine = navigator.onLine
    Object.defineProperty(window.navigator, 'onLine', { configurable: true, value: false })
    try {
      store.messagesByChannel['channel-2'] = [
        buildMessage({
          id: 'client-2',
          channelId: 'channel-2',
          clientMsgId: 'client-2',
          status: 'queued',
        }),
      ]
      await store.retryPendingMessages()
      expect(postsApiMock.create).toHaveBeenCalledTimes(1)
      expect(store.messagesByChannel['channel-2']?.[0]?.status).toBe('queued')
    } finally {
      Object.defineProperty(window.navigator, 'onLine', {
        configurable: true,
        value: originalOnLine,
      })
    }
  })

  it('auto-retries only queued messages sequentially and records retry failure state', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'client-q1',
        clientMsgId: 'client-q1',
        status: 'queued',
        content: 'first',
      }),
      buildMessage({
        id: 'client-q2',
        clientMsgId: 'client-q2',
        status: 'queued',
        content: 'second',
      }),
      buildMessage({
        id: 'client-failed',
        clientMsgId: 'client-failed',
        status: 'failed',
        content: 'manual only',
      }),
      buildMessage({ id: 'delivered', status: 'delivered' }),
    ]
    let resolveFirst!: (value: { data: unknown }) => void
    postsApiMock.create
      .mockImplementationOnce(
        () =>
          new Promise(resolve => {
            resolveFirst = resolve
          })
      )
      .mockRejectedValueOnce(new Error('still offline'))
      .mockResolvedValueOnce({
        data: buildPost({ id: 'server-q3', client_msg_id: 'client-q3', message: 'third' }),
      })

    const drain = store.retryPendingMessages()
    await Promise.resolve()
    expect(postsApiMock.create).toHaveBeenCalledTimes(1)
    expect(postsApiMock.create.mock.calls[0]?.[0]).toMatchObject({ client_msg_id: 'client-q1' })
    store.messagesByChannel['channel-1']!.push(
      buildMessage({
        id: 'client-q3',
        clientMsgId: 'client-q3',
        status: 'queued',
        content: 'third',
      })
    )

    resolveFirst({
      data: buildPost({ id: 'server-q1', client_msg_id: 'client-q1', message: 'first' }),
    })
    await drain

    expect(postsApiMock.create).toHaveBeenCalledTimes(3)
    expect(postsApiMock.create.mock.calls[1]?.[0]).toMatchObject({ client_msg_id: 'client-q2' })
    expect(postsApiMock.create.mock.calls[2]?.[0]).toMatchObject({ client_msg_id: 'client-q3' })
    const byId = new Map((store.messagesByChannel['channel-1'] || []).map(m => [m.id, m]))
    expect(byId.get('server-q1')?.status).toBe('delivered')
    expect(byId.get('client-q2')?.status).toBe('failed')
    expect(byId.get('server-q3')?.status).toBe('delivered')
    expect(byId.get('client-failed')?.status).toBe('failed')
  })

  it('keeps pending messages without clientMsgId across channel and thread merges', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({ id: 'local-no-id', status: 'queued', content: 'no client id' }),
    ]
    postsApiMock.list.mockResolvedValue({
      data: {
        messages: [buildPost({ id: 'server-1', message: 'server', seq: 1 })],
        read_state: { last_read_message_id: 1, first_unread_message_id: null },
      },
    })
    await store.fetchMessages('channel-1')
    expect(store.messagesByChannel['channel-1']?.map(m => m.id)).toEqual([
      'server-1',
      'local-no-id',
    ])

    store.repliesByThread['root-1'] = [
      buildMessage({ id: 'reply-no-id', rootId: 'root-1', status: 'failed' }),
    ]
    store.setThreadReplies('root-1', [
      buildMessage({ id: 'server-reply', rootId: 'root-1', status: 'delivered' }),
    ])
    expect(store.repliesByThread['root-1']?.map(m => m.id)).toEqual(['server-reply', 'reply-no-id'])
  })

  it('queues manual retry while offline without issuing REST, then drains it online', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'client-1',
        clientMsgId: 'client-1',
        status: 'failed',
        content: 'manual',
      }),
    ]
    const originalOnLine = navigator.onLine
    Object.defineProperty(window.navigator, 'onLine', { configurable: true, value: false })
    try {
      await store.retryMessage('client-1')
      expect(postsApiMock.create).not.toHaveBeenCalled()
      expect(store.messagesByChannel['channel-1']?.[0]?.status).toBe('queued')
    } finally {
      Object.defineProperty(window.navigator, 'onLine', {
        configurable: true,
        value: originalOnLine,
      })
    }

    postsApiMock.create.mockResolvedValue({
      data: buildPost({ id: 'server-1', client_msg_id: 'client-1', message: 'manual' }),
    })
    await store.retryPendingMessages()

    expect(postsApiMock.create).toHaveBeenCalledWith(
      expect.objectContaining({ client_msg_id: 'client-1' })
    )
    expect(store.messagesByChannel['channel-1']?.[0]).toMatchObject({
      id: 'server-1',
      status: 'delivered',
    })
  })

  it('ignores in-flight retries after resetSessionState and drains the new session freshly', async () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'client-old',
        clientMsgId: 'client-old',
        status: 'queued',
        content: 'old session',
      }),
    ]
    let resolveOld!: (value: { data: unknown }) => void
    let resolveNew!: (value: { data: unknown }) => void
    postsApiMock.create
      .mockImplementationOnce(
        () =>
          new Promise(resolve => {
            resolveOld = resolve
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise(resolve => {
            resolveNew = resolve
          })
      )
      .mockResolvedValueOnce({
        data: buildPost({ id: 'server-extra', client_msg_id: 'client-extra', message: 'extra' }),
      })

    const oldDrain = store.retryPendingMessages()
    await Promise.resolve()
    expect(postsApiMock.create).toHaveBeenCalledTimes(1)
    expect(postsApiMock.create.mock.calls[0]?.[0]).toMatchObject({ client_msg_id: 'client-old' })

    store.resetSessionState()
    expect(store.messagesByChannel).toEqual({})
    expect(store.repliesByThread).toEqual({})
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'client-new',
        clientMsgId: 'client-new',
        status: 'queued',
        content: 'new session',
      }),
    ]
    const newDrain = store.retryPendingMessages()
    await Promise.resolve()
    expect(postsApiMock.create).toHaveBeenCalledTimes(2)
    expect(postsApiMock.create.mock.calls[1]?.[0]).toMatchObject({ client_msg_id: 'client-new' })

    resolveOld({
      data: buildPost({ id: 'server-old', client_msg_id: 'client-old', message: 'old session' }),
    })
    await oldDrain
    expect(store.messagesByChannel['channel-1']?.map(m => m.id)).toEqual(['client-new'])
    expect(store.messagesByChannel['channel-1']?.[0]?.status).toBe('sending')

    store.messagesByChannel['channel-1']!.push(
      buildMessage({
        id: 'client-extra',
        clientMsgId: 'client-extra',
        status: 'queued',
        content: 'extra',
      })
    )
    const joinedDrain = store.retryPendingMessages()
    await Promise.resolve()
    expect(postsApiMock.create).toHaveBeenCalledTimes(2)

    resolveNew({
      data: buildPost({ id: 'server-new', client_msg_id: 'client-new', message: 'new session' }),
    })
    await Promise.all([newDrain, joinedDrain])
    expect(store.messagesByChannel['channel-1']?.map(m => m.id)).toEqual([
      'server-new',
      'server-extra',
    ])
    expect(store.messagesByChannel['channel-1']?.every(m => m.status === 'delivered')).toBe(true)
  })

  it('clears stale offline state in resetSessionState when navigator is online', () => {
    const store = useMessageStore()
    store.setNetworkOffline(true)
    expect(store.isClientOffline()).toBe(true)

    store.resetSessionState()

    expect(store.isClientOffline()).toBe(false)
  })

  it('preserves pending replies across thread refetch and setThreadReplies with echo dedupe', async () => {
    const store = useMessageStore()
    store.repliesByThread['root-1'] = [
      buildMessage({ id: 'reply-old', rootId: 'root-1', status: 'delivered' }),
      buildMessage({
        id: 'client-echo',
        clientMsgId: 'client-echo',
        rootId: 'root-1',
        status: 'sending',
        content: 'echo',
      }),
      buildMessage({
        id: 'client-fail',
        clientMsgId: 'client-fail',
        rootId: 'root-1',
        status: 'failed',
        content: 'failed',
      }),
      buildMessage({
        id: 'client-queue',
        clientMsgId: 'client-queue',
        rootId: 'root-1',
        status: 'queued',
        content: 'queued',
      }),
    ]
    postsApiMock.getThread.mockResolvedValue({
      data: {
        order: ['root-1', 'server-echo', 'server-new'],
        posts: {
          'root-1': buildPost({ id: 'root-1' }),
          'server-echo': buildPost({
            id: 'server-echo',
            root_post_id: 'root-1',
            pending_post_id: 'client-echo',
            message: 'echo',
            seq: 2,
          }),
          'server-new': buildPost({
            id: 'server-new',
            root_post_id: 'root-1',
            message: 'new',
            seq: 3,
          }),
        },
      },
    })

    await store.fetchThread('root-1')

    const fetched = store.repliesByThread['root-1'] || []
    expect(fetched.map(reply => reply.id)).toEqual([
      'server-echo',
      'server-new',
      'client-fail',
      'client-queue',
    ])
    expect(fetched.find(reply => reply.clientMsgId === 'client-echo')).toMatchObject({
      id: 'server-echo',
    })

    store.setThreadReplies('root-1', [
      buildMessage({ id: 'server-new', rootId: 'root-1', status: 'delivered', seq: 3 }),
      buildMessage({
        id: 'server-queue-echo',
        rootId: 'root-1',
        status: 'delivered',
        clientMsgId: 'client-queue',
        seq: 4,
      }),
    ])

    expect(store.repliesByThread['root-1']?.map(reply => reply.id)).toEqual([
      'server-new',
      'server-queue-echo',
      'client-fail',
    ])
  })
})
