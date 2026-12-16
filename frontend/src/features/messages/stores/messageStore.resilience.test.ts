import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useMessageStore } from '@/features/messages/stores/messageStore'
import type { Message } from '@/features/messages/stores/messageStore'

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

describe('message retry and offline resilience', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    setActivePinia(createPinia())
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
})
