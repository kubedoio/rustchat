// @vitest-environment jsdom

import { reactive } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const rootId = '11111111-1111-4111-8111-111111111111'
const replyId = '22222222-2222-4222-8222-222222222222'
const newReplyId = '33333333-3333-4333-8333-333333333333'
const channelId = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
const mmRoot = 'nretnretnfytdyetnretnretnr'
const mmNew = 'gc3ugc3ugpbu8y3ugc3ugc3ugc'
const mmChannel = 'ikikikikijfkinikikikikikie'
const mmUser = 'c3ugc3ugc3dgpbugc3ugc3ugca'
const baseTime = 1700000000000

const { v4Api } = vi.hoisted(() => ({
  v4Api: { get: vi.fn(), post: vi.fn(), put: vi.fn(), delete: vi.fn() },
}))
vi.mock('../../api/client', () => ({ default: {}, v4Api }))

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

const websocket = { onEvent: vi.fn(), offEvent: vi.fn() }

vi.mock('@/features/messages/stores/messageStore', async importOriginal => {
  const actual = await importOriginal<typeof import('@/features/messages/stores/messageStore')>()
  return actual
})
vi.mock('../../features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => channelStore,
}))
vi.mock('../../features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('../../composables/useWebSocket', () => ({ useWebSocket: () => websocket }))
vi.mock('../../composables/useMarkdownRenderer', () => ({
  useMarkdownRenderer: () => ({ renderMarkdown: (content: string) => content }),
}))

import { useThreadStore } from '@/features/messages/stores/threadStore'

enableAutoUnmount(afterEach)

function rawPost(id: string, message: string, extra: Record<string, unknown> = {}) {
  return {
    id,
    channel_id: 'ch-1',
    user_id: 'u-1',
    message,
    create_at: baseTime,
    update_at: baseTime,
    root_id: '',
    ...extra,
  }
}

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
      post: rawPost(rootId, 'Root message'),
      unread_replies: 0,
      unread_mentions: 0,
      is_following: false,
      ...overrides,
    },
  }
}

function threadPostsResponse(includeReply = true, posts: Record<string, unknown> | null = null) {
  const map = posts || {
    [rootId]: rawPost(rootId, 'Root message'),
    ...(includeReply
      ? {
          [replyId]: rawPost(replyId, 'Existing reply', {
            root_id: rootId,
            create_at: baseTime + 1000,
          }),
        }
      : {}),
  }
  return { data: { order: Object.keys(map), posts: map } }
}

function listResponse(threads: unknown[]) {
  return {
    data: {
      threads,
      total: threads.length,
      total_unread_threads: 0,
      total_unread_mentions: 0,
    },
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(r => (resolve = r))
  return { promise, resolve }
}

function setupApi(includeReply = true) {
  v4Api.get.mockImplementation((url: string) => {
    const path = url.split('?')[0]
    if (path.startsWith('/posts/')) return Promise.resolve(threadPostsResponse(includeReply))
    if (path.endsWith('/threads')) return Promise.resolve(listResponse([]))
    if (path.includes('/threads/')) return Promise.resolve(detailResponse())
    return Promise.reject(new Error(`unexpected GET ${url}`))
  })
  v4Api.post.mockImplementation((_url: string, body: Record<string, string>) =>
    Promise.resolve({
      data: rawPost(newReplyId, body.message, {
        root_id: body.root_id,
        user_id: 'u-self',
        pending_post_id: body.pending_post_id,
        create_at: baseTime + 2000,
      }),
    })
  )
  v4Api.put.mockImplementation((url: string) => {
    if (url.endsWith('/following')) return Promise.resolve(detailResponse({ is_following: true }))
    if (url.includes('/read/')) return Promise.resolve({ data: {} })
    return Promise.reject(new Error(`unexpected PUT ${url}`))
  })
  v4Api.delete.mockImplementation((url: string) => {
    if (url.endsWith('/following')) return Promise.resolve(detailResponse({ is_following: false }))
    return Promise.reject(new Error(`unexpected DELETE ${url}`))
  })
}

const markReadCalls = () => v4Api.put.mock.calls.filter(([url]) => String(url).includes('/read/'))
const postsGetCalls = () =>
  v4Api.get.mock.calls.filter(([url]) => String(url).startsWith('/posts/'))

async function mountThreadPanel(flush = true) {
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
  if (flush) await flushPromises()
  return wrapper
}

describe('ThreadPanel mobile UX', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    for (const mock of Object.values(v4Api)) mock.mockReset()
    localStorage.clear()
    channelStore.currentChannelId = 'ch-1'
    channelStore.currentChannel = { id: 'ch-1', team_id: 'team-1' }
    teamStore.currentTeamId = 'team-1'
    teamStore.members = []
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
  it('hydrates participants/following via v4 and exposes accessible touch controls', async () => {
    const wrapper = await mountThreadPanel()

    expect(v4Api.get).toHaveBeenCalledWith(`/posts/${rootId}/thread?limit=50`)
    expect(v4Api.get).toHaveBeenCalledWith(`/users/me/teams/team-1/threads/${rootId}`)
    expect(markReadCalls()).toHaveLength(1)
    expect(String(markReadCalls()[0]![0])).toContain(`/threads/${rootId}/read/`)

    const participants = wrapper.get('[data-testid="thread-participants"]')
    expect(participants.text()).toContain('alice')
    expect(participants.text()).toContain('self')
    expect(wrapper.text()).toContain('Root message')
    expect(wrapper.text()).toContain('Existing reply')

    expect(wrapper.get('textarea[aria-label="Reply to thread"]').exists()).toBe(true)
    const send = wrapper.get('button[aria-label="Send reply"]')
    expect(send.classes()).toEqual(expect.arrayContaining(['min-h-11', 'min-w-11']))
    expect(wrapper.get('[data-testid="thread-follow-toggle"]').classes()).toContain('min-h-11')
    const store = useThreadStore()
    const loadMore = vi.spyOn(store, 'loadMoreReplies').mockResolvedValue(undefined)
    store.hasMore = true
    await flushPromises()
    const more = wrapper.get('[data-testid="load-more-replies"]')
    expect(more.text()).toBe('Load more replies')
    expect(more.classes()).toContain('min-h-11')
    await more.trigger('click')
    expect(loadMore).toHaveBeenCalledOnce()
  })
  it('falls back to nickname, team member, and self names for participants', async () => {
    teamStore.members = [{ user_id: 'u-1', username: 'member-alice' }]
    v4Api.get.mockImplementation((url: string) => {
      const path = url.split('?')[0]
      if (path.startsWith('/posts/')) {
        return Promise.resolve(
          threadPostsResponse(false, {
            [rootId]: rawPost(rootId, 'Root message', {
              user_id: 'u-self',
              root_id: '',
            }),
            [replyId]: rawPost(replyId, 'Nick reply', {
              user_id: 'u-1',
              root_id: rootId,
            }),
          })
        )
      }
      if (path.includes('/threads/')) return Promise.resolve(detailResponse({ participants: [] }))
      return Promise.resolve(listResponse([]))
    })
    const wrapper = await mountThreadPanel()

    const participants = wrapper.get('[data-testid="thread-participants"]').text()
    expect(participants).toContain('self')
    expect(participants).toContain('member-alice')
  })
  it('wires follow/unfollow to v4 and surfaces follow errors separately', async () => {
    const wrapper = await mountThreadPanel()
    const getToggle = () => wrapper.get('[data-testid="thread-follow-toggle"]')

    expect(getToggle().text()).toBe('Follow')
    await getToggle().trigger('click')
    await flushPromises()
    expect(v4Api.put).toHaveBeenCalledWith(`/users/me/teams/team-1/threads/${rootId}/following`, {})
    expect(getToggle().text()).toBe('Following')
    expect(getToggle().attributes('aria-pressed')).toBe('true')

    await getToggle().trigger('click')
    await flushPromises()
    expect(v4Api.delete).toHaveBeenCalledWith(`/users/me/teams/team-1/threads/${rootId}/following`)
    expect(getToggle().text()).toBe('Follow')

    v4Api.put.mockRejectedValueOnce(new Error('follow denied'))
    await getToggle().trigger('click')
    await flushPromises()
    expect(getToggle().text()).toBe('Follow')
    expect(wrapper.findAll('[role="alert"]')).toHaveLength(1)
    expect(wrapper.get('[role="alert"]').text()).toContain('follow denied')
  })
  it('disables follow with an explanation when no team is available', async () => {
    teamStore.currentTeamId = null
    channelStore.currentChannel = { id: 'ch-1', team_id: undefined }
    const wrapper = await mountThreadPanel()
    const toggle = wrapper.get('[data-testid="thread-follow-toggle"]')

    expect(toggle.text()).toBe('No team')
    expect(toggle.attributes('disabled')).toBeDefined()
    expect(toggle.attributes('title')).toBe('No team available')
    await toggle.trigger('click')
    expect(v4Api.put.mock.calls.filter(([url]) => String(url).endsWith('/following'))).toHaveLength(
      0
    )
  })
  it('disables follow and retries when detail fails', async () => {
    // prettier-ignore
    v4Api.get.mockImplementationOnce(v4Api.get.getMockImplementation()!).mockRejectedValueOnce(new Error('detail down'))
    const wrapper = await mountThreadPanel()
    const toggle = wrapper.get('[data-testid="thread-follow-toggle"]')
    expect([toggle.text(), toggle.attributes('disabled')]).toEqual(['Unavailable', ''])
    expect(wrapper.get('[role="alert"]').text()).toContain('detail down')
    await wrapper.get('[role="alert"] button').trigger('click')
    await flushPromises()
    expect(wrapper.get('[data-testid="thread-follow-toggle"]').text()).toBe('Follow')
  })
  it('shows list loading, empty, and error states', async () => {
    uiStore.rhsContextId = null
    const pending = deferred<any>()
    v4Api.get.mockImplementationOnce(() => pending.promise)
    const wrapper = await mountThreadPanel(false)
    await flushPromises()
    expect(wrapper.get('[data-testid="thread-list-panel"]').attributes('aria-busy')).toBe('true')
    expect(wrapper.get('[role="status"]').text()).toContain('Loading threads')
    pending.resolve(listResponse([]))
    await flushPromises()
    expect(wrapper.text()).toContain('No followed threads yet')
    expect(wrapper.get('[data-testid="thread-list-panel"]').attributes('aria-busy')).toBe('false')
    wrapper.unmount()

    v4Api.get.mockRejectedValueOnce(new Error('list failed'))
    const failed = await mountThreadPanel()
    expect(failed.get('[role="alert"]').text()).toContain('list failed')
  })
  it('opens a normalized thread from the list and selects its channel', async () => {
    uiStore.rhsContextId = null
    const original = v4Api.get.getMockImplementation()!
    v4Api.get.mockImplementation((url: string) => {
      const path = url.split('?')[0]
      if (path.endsWith('/threads')) {
        return Promise.resolve(
          listResponse([
            {
              id: mmRoot,
              reply_count: 1,
              last_reply_at: baseTime,
              last_viewed_at: 0,
              participants: [{ id: mmUser, nickname: 'ListAlice' }],
              post: rawPost(mmRoot, 'Listed thread root', { channel_id: mmChannel }),
              unread_replies: 0,
              unread_mentions: 0,
              is_following: true,
            },
          ])
        )
      }
      return original(url)
    })
    const wrapper = await mountThreadPanel()

    const list = wrapper.get('[data-testid="thread-list-panel"]')
    expect(wrapper.text()).toContain('Listed thread root')
    expect(wrapper.text()).toContain('ListAlice')
    expect(list.get('[data-thread-id]').classes()).toContain('min-h-11')
    await list.get('[data-thread-id]').trigger('click')
    await flushPromises()
    expect(channelStore.selectChannel).toHaveBeenCalledWith(channelId)
    expect(uiStore.openRhs).toHaveBeenCalledWith('thread', rootId)
    expect(wrapper.text()).toContain('Root message')
  })
  it('sends replies via v4 POST /posts and renders the reply exactly once', async () => {
    setupApi(false)
    const wrapper = await mountThreadPanel()
    const replyText = 'My new mobile reply'
    await wrapper.get('textarea[aria-label="Reply to thread"]').setValue(replyText)
    await wrapper.get('button[aria-label="Send reply"]').trigger('click')
    await flushPromises()

    expect(v4Api.post).toHaveBeenCalledTimes(1)
    const payload = v4Api.post.mock.calls[0]![1]
    expect(payload).toMatchObject({
      channel_id: 'ch-1',
      root_id: rootId,
      parent_id: rootId,
      message: replyText,
    })
    expect(payload.pending_post_id).toBeTruthy()
    expect(wrapper.text().split(replyText).length - 1).toBe(1)
    expect(
      (wrapper.get('textarea[aria-label="Reply to thread"]').element as HTMLTextAreaElement).value
    ).toBe('')
  })
  it('keeps the draft, reuses pending_post_id, and retries a failed reply from UI', async () => {
    setupApi(false)
    v4Api.post.mockRejectedValueOnce(new Error('network down'))
    const wrapper = await mountThreadPanel()
    const input = wrapper.get('textarea[aria-label="Reply to thread"]')
    await input.setValue('Retry me')
    await wrapper.get('button[aria-label="Send reply"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[role="alert"]').text()).toContain('network down')
    expect((input.element as HTMLTextAreaElement).value).toBe('Retry me')
    expect(wrapper.text()).not.toContain('Retry me')
    const firstPending = v4Api.post.mock.calls[0]![1].pending_post_id

    const retry = wrapper.findAll('button').find(button => button.text() === 'Retry')
    expect(retry).toBeDefined()
    await retry!.trigger('click')
    await flushPromises()

    expect(v4Api.post).toHaveBeenCalledTimes(2)
    expect(v4Api.post.mock.calls[1]![1].pending_post_id).toBe(firstPending)
    expect(wrapper.text().split('Retry me').length - 1).toBe(1)
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect((input.element as HTMLTextAreaElement).value).toBe('')
  })
  it('shows a thread load error with a retry button that reloads', async () => {
    const original = v4Api.get.getMockImplementation()!
    let fail = true
    v4Api.get.mockImplementation((url: string) => {
      if (fail && url.startsWith('/posts/')) {
        fail = false
        return Promise.reject(new Error('load failed'))
      }
      return original(url)
    })
    const wrapper = await mountThreadPanel()

    expect(wrapper.get('[role="alert"]').text()).toContain('load failed')
    expect(markReadCalls()).toHaveLength(0)
    await wrapper
      .findAll('button')
      .find(button => button.text() === 'Retry')!
      .trigger('click')
    await flushPromises()

    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('Root message')
    expect(markReadCalls()).toHaveLength(1)
  })
  it('parses stringified WS posts, filters by thread/channel, dedupes, and deletes', async () => {
    const wrapper = await mountThreadPanel()
    const listener = (event: string) =>
      websocket.onEvent.mock.calls.find(([name]) => name === event)?.[1] as (data: unknown) => void
    const posted = listener('posted')
    const deleted = listener('post_deleted')
    expect(posted).toBeTypeOf('function')

    posted({
      post: JSON.stringify(rawPost(mmNew, 'WS reply', { root_id: mmRoot, user_id: mmUser })),
      sender_name: 'wsAlice',
    })
    await flushPromises()
    expect(wrapper.text().split('WS reply').length - 1).toBe(1)
    expect(wrapper.get('[data-testid="thread-participants"]').text()).toContain('wsAlice')

    posted({
      post: JSON.stringify(rawPost(mmNew, 'WS reply', { root_id: mmRoot, user_id: mmUser })),
      sender_name: 'wsAlice',
    })
    posted({ post: JSON.stringify(rawPost(mmNew, 'Wrong root', { root_id: replyId })) })
    posted({
      post: JSON.stringify(
        rawPost(mmNew, 'Wrong channel', { root_id: mmRoot, channel_id: 'other-ch' })
      ),
    })
    posted({ post: '{bad json' })
    await flushPromises()
    expect(wrapper.text().split('WS reply').length - 1).toBe(1)
    expect(wrapper.text()).not.toContain('Wrong root')
    expect(wrapper.text()).not.toContain('Wrong channel')

    deleted({ post_id: mmNew })
    await flushPromises()
    expect(wrapper.text()).not.toContain('WS reply')

    uiStore.rhsView = 'info'
    uiStore.rhsContextId = null
    await flushPromises()
    expect(useThreadStore().isOpen).toBe(false)
    wrapper.unmount()
    expect(websocket.offEvent).toHaveBeenCalledWith('posted', posted)
    expect(websocket.offEvent).toHaveBeenCalledWith('post_deleted', deleted)
  })
  it('ignores channel changes in the watcher and does not duplicate requests or mark-read', async () => {
    await mountThreadPanel()
    expect(postsGetCalls()).toHaveLength(1)
    expect(markReadCalls()).toHaveLength(1)

    channelStore.currentChannelId = 'ch-2'
    channelStore.currentChannel = { id: 'ch-2', team_id: 'team-1' }
    await flushPromises()
    expect(postsGetCalls()).toHaveLength(1)
    expect(markReadCalls()).toHaveLength(1)

    await useThreadStore().openThread(rootId)
    expect(postsGetCalls()).toHaveLength(1)
    expect(markReadCalls()).toHaveLength(1)
  })
})
