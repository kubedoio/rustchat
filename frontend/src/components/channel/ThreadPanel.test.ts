// @vitest-environment jsdom

import { reactive } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const rootId = '11111111-1111-4111-8111-111111111111'
const replyId = '22222222-2222-4222-8222-222222222222'
const newReplyId = '33333333-3333-4333-8333-333333333333'
const baseTime = 1700000000000

const authStore = reactive({
  user: {
    id: 'u-self',
    username: 'self',
    display_name: 'Self',
    avatar_url: '',
  } as Record<string, any> | null,
})

const teamStore = reactive({
  currentTeamId: 'team-1' as string | null,
  members: [] as any[],
})

const channelStore = reactive({
  currentChannelId: 'ch-1' as string | null,
  currentChannel: { id: 'ch-1', team_id: 'team-1' } as any,
  selectChannel: vi.fn((id: string) => {
    channelStore.currentChannelId = id
  }),
})

const uiStore = reactive({
  rhsContextId: rootId as string | null,
  rhsView: 'thread' as string | null,
  isRhsOpen: true,
  openRhs: vi.fn((view: string | null, contextId?: string) => {
    uiStore.rhsView = view
    uiStore.rhsContextId = contextId || null
  }),
  toggleRhs: vi.fn(),
  closeRhs: vi.fn(),
})

const websocket = {
  onEvent: vi.fn(),
  offEvent: vi.fn(),
}

const threadsApi = {
  get: vi.fn(),
  getPostsThread: vi.fn(),
  follow: vi.fn(),
  unfollow: vi.fn(),
  reply: vi.fn(),
  markAsRead: vi.fn(),
  list: vi.fn(),
  markAllAsRead: vi.fn(),
  markAsUnread: vi.fn(),
}

vi.mock('@/features/messages/stores/messageStore', async importOriginal => {
  const actual = await importOriginal<typeof import('@/features/messages/stores/messageStore')>()
  return actual
})
vi.mock('../../features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelStore', () => ({ useChannelStore: () => channelStore }))
vi.mock('../../features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('../../composables/useWebSocket', () => ({ useWebSocket: () => websocket }))
vi.mock('../../api/threads', () => ({ threadsApi }))
vi.mock('../../composables/useMarkdownRenderer', () => ({
  useMarkdownRenderer: () => ({ renderMarkdown: (content: string) => content }),
}))

function detailResponse(overrides: Record<string, unknown> = {}) {
  return {
    data: {
      id: rootId,
      reply_count: 1,
      last_reply_at: baseTime,
      last_viewed_at: 0,
      participants: [
        { id: 'u-1', username: 'alice' },
        { id: 'u-self', username: 'self' },
      ],
      post: {
        id: rootId,
        channel_id: 'ch-1',
        user_id: 'u-1',
        message: 'Root message',
        create_at: baseTime,
      },
      unread_replies: 0,
      unread_mentions: 0,
      is_following: false,
      ...overrides,
    },
  }
}

function threadPostsResponse(includeReply = true) {
  const posts: Record<string, unknown> = {
    [rootId]: {
      id: rootId,
      channel_id: 'ch-1',
      user_id: 'u-1',
      message: 'Root message',
      create_at: baseTime,
      root_id: '',
    },
  }
  const order = [rootId]
  if (includeReply) {
    order.push(replyId)
    posts[replyId] = {
      id: replyId,
      channel_id: 'ch-1',
      user_id: 'u-1',
      message: 'Existing reply',
      create_at: baseTime + 1000,
      root_id: rootId,
    }
  }
  return { data: { order, posts } }
}

function setupApi(includeReply = true) {
  threadsApi.get.mockResolvedValue(detailResponse())
  threadsApi.getPostsThread.mockResolvedValue(threadPostsResponse(includeReply))
  threadsApi.markAsRead.mockResolvedValue(detailResponse())
  threadsApi.follow.mockResolvedValue(detailResponse({ is_following: true }))
  threadsApi.unfollow.mockResolvedValue(detailResponse({ is_following: false }))
}

async function mountThreadPanel() {
  const ThreadPanel = (await import('./ThreadPanel.vue')).default
  const wrapper = mount(ThreadPanel, {
    global: {
      stubs: {
        RcAvatar: true,
        FilePreview: true,
        ImageGallery: true,
        teleport: true,
      },
    },
  })
  await flushPromises()
  return wrapper
}

describe('ThreadPanel mobile UX', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    localStorage.clear()
    channelStore.currentChannelId = 'ch-1'
    channelStore.currentChannel = { id: 'ch-1', team_id: 'team-1' }
    uiStore.rhsContextId = rootId
    uiStore.rhsView = 'thread'
    authStore.user = {
      id: 'u-self',
      username: 'self',
      display_name: 'Self',
      avatar_url: '',
    }
    setupApi()
  })

  it('hydrates participants/following via v4 and renders non-empty participants', async () => {
    const wrapper = await mountThreadPanel()

    expect(threadsApi.get).toHaveBeenCalledWith(rootId, 'team-1')
    expect(threadsApi.getPostsThread).toHaveBeenCalledWith(rootId, { limit: 50 })
    expect(threadsApi.markAsRead).toHaveBeenCalledWith(rootId, 'team-1')

    const participants = wrapper.find('[data-testid="thread-participants"]')
    expect(participants.exists()).toBe(true)
    expect(participants.text()).toContain('alice')
    expect(participants.text()).toContain('self')
    expect(wrapper.text()).toContain('Root message')
    expect(wrapper.text()).toContain('Existing reply')
  })

  it('wires follow/unfollow to v4 thread APIs and surfaces errors', async () => {
    const wrapper = await mountThreadPanel()
    const getToggle = () => wrapper.get('[data-testid="thread-follow-toggle"]')

    expect(getToggle().text()).toBe('Follow')
    await getToggle().trigger('click')
    await flushPromises()
    expect(threadsApi.follow).toHaveBeenCalledWith(rootId, 'team-1')
    expect(getToggle().text()).toBe('Following')
    expect(getToggle().attributes('aria-pressed')).toBe('true')

    await getToggle().trigger('click')
    await flushPromises()
    expect(threadsApi.unfollow).toHaveBeenCalledWith(rootId, 'team-1')
    expect(getToggle().text()).toBe('Follow')

    threadsApi.follow.mockRejectedValueOnce(new Error('follow denied'))
    await getToggle().trigger('click')
    await flushPromises()
    expect(getToggle().text()).toBe('Follow')
    expect(wrapper.find('[role="alert"]').text()).toContain('follow denied')
  })

  it('sends replies via v4 POST /posts and renders the reply exactly once', async () => {
    setupApi(false)
    threadsApi.reply.mockImplementation(async (payload: Record<string, string>) => ({
      data: {
        id: newReplyId,
        channel_id: 'ch-1',
        user_id: 'u-self',
        message: payload.message,
        root_id: rootId,
        create_at: baseTime + 2000,
        pending_post_id: payload.pending_post_id,
      },
    }))
    const wrapper = await mountThreadPanel()

    const replyText = 'My new mobile reply'
    await wrapper.get('textarea[aria-label="Reply to thread"]').setValue(replyText)
    await wrapper.get('button[aria-label="Send reply"]').trigger('click')
    await flushPromises()

    expect(threadsApi.reply).toHaveBeenCalledTimes(1)
    const payload = threadsApi.reply.mock.calls[0]![0]
    expect(payload).toMatchObject({
      channel_id: 'ch-1',
      root_id: rootId,
      message: replyText,
    })
    expect(payload.pending_post_id).toBeTruthy()
    expect(wrapper.text().split(replyText).length - 1).toBe(1)
    expect(
      (wrapper.get('textarea[aria-label="Reply to thread"]').element as HTMLTextAreaElement).value
    ).toBe('')
  })

  it('keeps the draft and offers retry when a reply fails', async () => {
    setupApi(false)
    threadsApi.reply.mockRejectedValueOnce(new Error('network down'))
    const wrapper = await mountThreadPanel()

    const input = wrapper.get('textarea[aria-label="Reply to thread"]')
    await input.setValue('Retry me')
    await wrapper.get('button[aria-label="Send reply"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[role="alert"]').text()).toContain('network down')
    expect((input.element as HTMLTextAreaElement).value).toBe('Retry me')
    expect(wrapper.text()).not.toContain('Retry me')

    threadsApi.reply.mockImplementationOnce(async (payload: Record<string, string>) => ({
      data: {
        id: newReplyId,
        channel_id: 'ch-1',
        user_id: 'u-self',
        message: payload.message,
        root_id: rootId,
        create_at: baseTime + 3000,
        pending_post_id: payload.pending_post_id,
      },
    }))
    const retryButton = wrapper.findAll('button').find(button => button.text() === 'Retry')
    expect(retryButton).toBeDefined()
    await retryButton!.trigger('click')
    await flushPromises()

    expect(threadsApi.reply).toHaveBeenCalledTimes(2)
    expect(wrapper.text().split('Retry me').length - 1).toBe(1)
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect((input.element as HTMLTextAreaElement).value).toBe('')
  })

  it('renders followed threads in ThreadListPanel and opens the thread', async () => {
    threadsApi.list.mockResolvedValue({
      data: {
        threads: [
          {
            id: rootId,
            reply_count: 1,
            last_reply_at: baseTime,
            last_viewed_at: 0,
            participants: [{ id: 'u-1', username: 'alice' }],
            post: {
              id: rootId,
              channel_id: 'ch-1',
              user_id: 'u-1',
              message: 'Listed thread root',
              create_at: baseTime,
            },
            unread_replies: 0,
            unread_mentions: 0,
            is_following: true,
          },
        ],
        total: 1,
        total_unread_threads: 0,
        total_unread_mentions: 0,
      },
    })
    const ThreadListPanel = (await import('./ThreadListPanel.vue')).default
    const wrapper = mount(ThreadListPanel, { global: { stubs: { RcAvatar: true } } })
    await flushPromises()

    expect(threadsApi.list).toHaveBeenCalledWith('team-1', { page: 0, per_page: 50 })
    expect(wrapper.text()).toContain('Listed thread root')
    expect(wrapper.text()).toContain('alice')
    await wrapper.get('[data-thread-id]').trigger('click')
    expect(uiStore.openRhs).toHaveBeenCalledWith('thread', rootId)
  })
})
