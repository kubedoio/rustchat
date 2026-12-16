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

describe('message reaction scoped restore', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  function makeReactions() {
    return [
      { emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] },
      { emoji: '👍', apiKey: '+1', count: 1, users: ['user-a'] },
      { emoji: '😄', apiKey: 'smile', count: 1, users: ['user-a'] },
    ]
  }

  it('restores only the target bucket across channel and thread caches without clobbering concurrent state', () => {
    const store = useMessageStore()
    const unrelatedChannel = buildMessage({
      id: 'post-2',
      reactions: [{ emoji: '👍', apiKey: '+1', count: 1, users: ['user-z'] }],
    })
    const unrelatedReply = buildMessage({
      id: 'post-3',
      reactions: [{ emoji: '👍', apiKey: '+1', count: 1, users: ['user-y'] }],
    })
    store.messagesByChannel['channel-1'] = [
      buildMessage({ id: 'post-1', reactions: makeReactions() }),
      unrelatedChannel,
    ]
    store.repliesByThread['root-1'] = [
      buildMessage({ id: 'post-1', reactions: makeReactions() }),
      unrelatedReply,
    ]
    const snapshot = { emoji: '👍', apiKey: '+1', count: 1, users: ['user-a'] }

    store.handleReactionRemoved({
      post_id: 'post-1',
      user_id: 'user-a',
      emoji_name: '+1',
    })
    store.handleReactionAdded({
      post_id: 'post-1',
      user_id: 'user-c',
      emoji_name: '+1',
    })
    store.handleReactionAdded({
      post_id: 'post-1',
      user_id: 'user-c',
      emoji_name: 'heart',
    })
    store.restoreReaction('post-1', '👍', snapshot, 1, 'user-a')

    const expected = [
      { emoji: '❤️', apiKey: 'heart', count: 2, users: ['user-a', 'user-c'] },
      { emoji: '👍', apiKey: '+1', count: 2, users: ['user-a', 'user-c'] },
      { emoji: '😄', apiKey: 'smile', count: 1, users: ['user-a'] },
    ]
    const channelReactions = store.messagesByChannel['channel-1']?.[0]?.reactions || []
    const threadReactions = store.repliesByThread['root-1']?.[0]?.reactions || []
    expect(channelReactions).toEqual(expected)
    expect(threadReactions).toEqual(expected)
    expect(store.messagesByChannel['channel-1']?.[1]?.reactions).toEqual([
      { emoji: '👍', apiKey: '+1', count: 1, users: ['user-z'] },
    ])
    expect(store.repliesByThread['root-1']?.[1]?.reactions).toEqual([
      { emoji: '👍', apiKey: '+1', count: 1, users: ['user-y'] },
    ])
    expect(snapshot.users).toEqual(['user-a'])
    expect(channelReactions[1]?.users).not.toBe(snapshot.users)
    expect(threadReactions[1]?.users).not.toBe(snapshot.users)
    expect(channelReactions[1]?.users).not.toBe(threadReactions[1]?.users)
    channelReactions[1]?.users.push('user-mutated')
    expect(threadReactions[1]?.users).toEqual(['user-a', 'user-c'])
    expect(snapshot.users).toEqual(['user-a'])
  })

  it('restores a removed only-me bucket at its prior index without dropping sibling buckets', () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({ id: 'post-1', reactions: makeReactions() }),
    ]
    store.repliesByThread['root-1'] = [buildMessage({ id: 'post-1', reactions: makeReactions() })]
    const snapshot = { emoji: '👍', apiKey: '+1', count: 1, users: ['user-a'] }

    store.handleReactionRemoved({ post_id: 'post-1', user_id: 'user-a', emoji_name: '+1' })
    store.restoreReaction('post-1', '👍', snapshot, 1, 'user-a')

    const expected = [
      { emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] },
      { emoji: '👍', apiKey: '+1', count: 1, users: ['user-a'] },
      { emoji: '😄', apiKey: 'smile', count: 1, users: ['user-a'] },
    ]
    expect(store.messagesByChannel['channel-1']?.[0]?.reactions).toEqual(expected)
    expect(store.repliesByThread['root-1']?.[0]?.reactions).toEqual(expected)
  })

  it('restores a null snapshot by removing only the acting user and keeping concurrent remote users', () => {
    const store = useMessageStore()
    store.messagesByChannel['channel-1'] = [
      buildMessage({
        id: 'post-1',
        reactions: [{ emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] }],
      }),
    ]
    store.repliesByThread['root-1'] = [
      buildMessage({
        id: 'post-1',
        reactions: [{ emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] }],
      }),
    ]
    store.messagesByChannel['channel-2'] = [
      buildMessage({
        id: 'post-2',
        reactions: [{ emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] }],
      }),
    ]
    store.repliesByThread['root-2'] = [
      buildMessage({
        id: 'post-2',
        reactions: [{ emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] }],
      }),
    ]

    store.handleReactionAdded({ post_id: 'post-1', user_id: 'user-a', emoji_name: '+1' })
    store.handleReactionAdded({ post_id: 'post-1', user_id: 'user-b', emoji_name: '+1' })
    store.handleReactionAdded({ post_id: 'post-2', user_id: 'user-a', emoji_name: '+1' })
    store.restoreReaction('post-1', '👍', null, -1, 'user-a')
    store.restoreReaction('post-2', '👍', null, -1, 'user-a')

    for (const reactions of [
      store.messagesByChannel['channel-1']?.[0]?.reactions,
      store.repliesByThread['root-1']?.[0]?.reactions,
    ]) {
      expect(reactions).toEqual([
        { emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] },
        { emoji: '👍', apiKey: '+1', count: 1, users: ['user-b'] },
      ])
    }
    for (const reactions of [
      store.messagesByChannel['channel-2']?.[0]?.reactions,
      store.repliesByThread['root-2']?.[0]?.reactions,
    ]) {
      expect(reactions).toEqual([{ emoji: '❤️', apiKey: 'heart', count: 1, users: ['user-a'] }])
    }
  })
})
