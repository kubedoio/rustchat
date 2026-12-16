import { beforeEach, describe, expect, it } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useMessageStore } from '@/features/messages/stores/messageStore'
import type { Message } from '@/features/messages/stores/messageStore'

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
