// @vitest-environment jsdom

import { reactive } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Post } from '../../../api/posts'

const { v4Api } = vi.hoisted(() => ({
  v4Api: { get: vi.fn(), post: vi.fn(), put: vi.fn(), delete: vi.fn() },
}))
vi.mock('../../../api/client', () => ({ v4Api }))

const teamStore = reactive({
  currentTeamId: 'team-1' as string | null,
  members: [] as any[],
})
const channelStore = reactive({
  currentChannel: { id: 'ch-1', team_id: 'team-1' } as any,
})
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => channelStore,
}))

import { useThreadStore } from './threadStore'

const rootId = '11111111-1111-4111-8111-111111111111'
const replyId = '22222222-2222-4222-8222-222222222222'
const newReplyId = '33333333-3333-4333-8333-333333333333'
const otherRootId = '55555555-5555-4555-8555-555555555555'
const mmRoot = 'nretnretnfytdyetnretnretnr'
const mmReply = 'retnretnrjbnfytnretnretnre'
const mmNew = 'gc3ugc3ugpbu8y3ugc3ugc3ugc'
const mmUser = 'c3ugc3ugc3dgpbugc3ugc3ugca'
const userId = '66666666-6666-4666-8666-666666666666'
const baseTime = 1700000000000

// Fixtures mirror the expected v4 shapes, not live backend gaps: thread detail
// metadata currently omits files for the parent, and delete_post broadcasts
// {post_id, channel_id} which map_envelope_to_mm drops until PostResponse
// deserialization succeeds (backend coordination required).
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

function postsResponse(id: string, message: string, reply = false) {
  const order = reply ? [id, replyId] : [id]
  const posts: Record<string, unknown> = {
    [id]: rawPost(id, message, { reply_count: reply ? 1 : 0 }),
  }
  if (reply) {
    posts[replyId] = rawPost(replyId, 'Existing reply', {
      root_id: id,
      create_at: baseTime + 1000,
    })
  }
  return { data: { order, posts } }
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
      post: {
        id: rootId,
        channel_id: 'ch-1',
        user_id: 'u-1',
        message: 'Root',
        create_at: baseTime,
      },
      unread_replies: 0,
      unread_mentions: 0,
      is_following: false,
      ...overrides,
    },
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function setupApi() {
  v4Api.get.mockImplementation((url: string) => {
    const path = url.split('?')[0]
    if (path.startsWith('/posts/')) {
      const id = path.split('/')[2]!
      return Promise.resolve(postsResponse(id, `Root ${id}`, id === rootId || id === mmRoot))
    }
    if (path.includes('/threads/')) return Promise.resolve(detailResponse())
    return Promise.reject(new Error(`unexpected GET ${url}`))
  })
  v4Api.put.mockImplementation((url: string) => {
    if (url.endsWith('/following')) return Promise.resolve(detailResponse({ is_following: true }))
    if (url.includes('/read/')) return Promise.resolve({ data: {} })
    return Promise.reject(new Error(`unexpected PUT ${url}`))
  })
  v4Api.delete.mockImplementation((url: string) => {
    if (url.endsWith('/following')) return Promise.resolve(detailResponse({ is_following: false }))
    return Promise.reject(new Error(`unexpected DELETE ${url}`))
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
}

const markReadCalls = () => v4Api.put.mock.calls.filter(([url]) => String(url).includes('/read/'))

describe('threadStore', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    for (const mock of Object.values(v4Api)) mock.mockReset()
    localStorage.clear()
    teamStore.currentTeamId = 'team-1'
    teamStore.members = []
    channelStore.currentChannel = { id: 'ch-1', team_id: 'team-1' }
    setupApi()
  })

  it('normalizes Mattermost IDs/order and marks read once per opened thread', async () => {
    v4Api.get.mockImplementation((url: string) => {
      const path = url.split('?')[0]
      if (path.startsWith('/posts/')) {
        return Promise.resolve({
          data: {
            order: [mmRoot, mmReply],
            posts: {
              [mmRoot]: rawPost(mmRoot, 'Root'),
              [mmReply]: rawPost(mmReply, 'Reply', { root_id: mmRoot, create_at: baseTime + 1 }),
            },
          },
        })
      }
      return Promise.resolve(
        detailResponse({ participants: [{ id: mmReply, username: 'alice' }], is_following: true })
      )
    })
    const store = useThreadStore()

    await store.openThread(mmRoot)
    expect(store.parentPostId).toBe(rootId)
    expect(store.parentPost?.id).toBe(rootId)
    expect(store.replies.map(reply => reply.id)).toEqual([replyId])
    expect(store.participants).toEqual([{ id: replyId, username: 'alice' }])
    expect(store.isFollowing).toBe(true)
    expect(v4Api.get).toHaveBeenCalledWith(`/posts/${rootId}/thread?limit=50`)
    expect(v4Api.get).toHaveBeenCalledWith(`/users/me/teams/team-1/threads/${rootId}`)
    expect(markReadCalls()).toHaveLength(1)
    expect(String(markReadCalls()[0]![0])).toContain(`/threads/${rootId}/read/`)

    await store.openThread(mmRoot)
    await store.openThread(rootId)
    expect(v4Api.get.mock.calls.filter(([url]) => String(url).startsWith('/posts/'))).toHaveLength(
      1
    )
    expect(markReadCalls()).toHaveLength(1)
  })

  it('records load errors without mark-read and retries the same thread', async () => {
    const original = v4Api.get.getMockImplementation()!
    let fail = true
    v4Api.get.mockImplementation((url: string) => {
      if (fail && url.startsWith('/posts/')) {
        fail = false
        return Promise.reject(new Error('load failed'))
      }
      return original(url)
    })
    const store = useThreadStore()

    await store.openThread(rootId)
    expect(store.error).toBe('load failed')
    expect(store.isLoading).toBe(false)
    expect(markReadCalls()).toHaveLength(0)

    await store.openThread(rootId)
    expect(store.error).toBeNull()
    expect(store.parentPost?.message).toBe(`Root ${rootId}`)
    expect(store.replies).toHaveLength(1)
    expect(markReadCalls()).toHaveLength(1)
  })

  it('surfaces follow-state failures without hiding content and retries', async () => {
    const original = v4Api.get.getMockImplementation()!
    let fail = true
    v4Api.get.mockImplementation((url: string) => {
      if (fail && url.includes(`/threads/${rootId}`)) {
        fail = false
        return Promise.reject(new Error('detail down'))
      }
      return original(url)
    })
    const store = useThreadStore()
    await store.openThread(rootId)
    expect(store.detailError).toBe('detail down')
    expect(store.parentPost?.message).toBe(`Root ${rootId}`)
    expect(store.replies).toHaveLength(1)
    expect(store.isFollowing).toBe(false)
    expect(markReadCalls()).toHaveLength(1)
    await store.setFollow(true)
    expect(v4Api.put.mock.calls.filter(([url]) => String(url).endsWith('/following'))).toHaveLength(
      0
    )
    await store.openThread(rootId)
    expect(store.detailError).toBeNull()
    await store.setFollow(true)
    expect(store.isFollowing).toBe(true)
  })

  it('ignores stale detail failures after switching threads', async () => {
    const detail = deferred<any>()
    let started!: () => void
    const detailStarted = new Promise<void>(resolve => (started = resolve))
    const original = v4Api.get.getMockImplementation()!
    v4Api.get.mockImplementation((url: string) => {
      if (url === `/users/me/teams/team-1/threads/${rootId}`) {
        started()
        return detail.promise
      }
      return original(url)
    })
    const store = useThreadStore()
    const loadA = store.openThread(rootId)
    await detailStarted
    await store.openThread(otherRootId)
    detail.reject(new Error('stale detail failure'))
    await loadA
    expect(store.parentPostId).toBe(otherRootId)
    expect(store.detailError).toBeNull()
  })

  it('ignores stale load responses after switching threads', async () => {
    const first = deferred<any>()
    const second = deferred<any>()
    v4Api.get.mockImplementation((url: string) => {
      const path = url.split('?')[0]
      if (path.startsWith(`/posts/${rootId}/`)) return first.promise
      if (path.startsWith(`/posts/${otherRootId}/`)) return second.promise
      return Promise.resolve(detailResponse())
    })
    const store = useThreadStore()

    const loadA = store.openThread(rootId)
    const loadB = store.openThread(otherRootId)
    second.resolve(postsResponse(otherRootId, 'Current B'))
    await loadB
    first.resolve(postsResponse(rootId, 'Stale A'))
    await loadA

    expect(store.parentPostId).toBe(otherRootId)
    expect(store.parentPost?.message).toBe('Current B')
    expect(markReadCalls()).toHaveLength(1)
    expect(String(markReadCalls()[0]![0])).toContain(`/threads/${otherRootId}/read/`)
  })

  it('ignores stale follow and reply mutations after switching threads', async () => {
    const store = useThreadStore()
    await store.openThread(rootId)
    const follow = deferred<any>()
    v4Api.put.mockImplementation((url: string) => {
      if (url.endsWith('/following')) return follow.promise
      if (url.includes('/read/')) return Promise.resolve({ data: {} })
      return Promise.reject(new Error(`unexpected PUT ${url}`))
    })
    const updating = store.setFollow(true)
    const reply = deferred<any>()
    v4Api.post.mockImplementationOnce(() => reply.promise)
    const sending = store.sendReply('stale reply')
    expect(store.isUpdatingFollow).toBe(true)
    expect(store.isSending).toBe(true)

    await store.openThread(otherRootId)
    follow.resolve(detailResponse({ is_following: true }))
    reply.reject(new Error('stale send failure'))
    await Promise.all([updating, sending])

    expect(store.parentPostId).toBe(otherRootId)
    expect(store.isFollowing).toBe(false)
    expect(store.followError).toBeNull()
    expect(store.replyError).toBeNull()
    expect(store.draft).toBe('')
    expect(store.isUpdatingFollow).toBe(false)
    expect(store.isSending).toBe(false)

    await store.openThread(rootId)
    const failedFollow = deferred<any>()
    v4Api.put.mockImplementationOnce(() => failedFollow.promise)
    const followAgain = store.setFollow(true)
    await store.openThread(otherRootId)
    failedFollow.reject(new Error('stale follow failure'))
    await followAgain
    expect(store.parentPostId).toBe(otherRootId)
    expect(store.followError).toBeNull()
    expect(store.isFollowing).toBe(false)
  })

  it('ignores stale loadMoreReplies responses after switching threads', async () => {
    const store = useThreadStore()
    const baseGet = v4Api.get.getMockImplementation()!
    v4Api.get.mockImplementation((url: string) => {
      if (url === `/posts/${rootId}/thread?limit=50`) {
        return Promise.resolve({
          data: {
            order: [rootId],
            posts: { [rootId]: rawPost(rootId, 'Root', { reply_count: 0 }) },
            next_cursor: 'cursor-1',
          },
        })
      }
      return baseGet(url)
    })
    await store.openThread(rootId)
    expect(store.hasMore).toBe(true)
    const more = deferred<any>()
    v4Api.get.mockImplementation((url: string) => {
      if (url.includes('cursor=cursor-1')) return more.promise
      return baseGet(url)
    })
    const loadingMore = store.loadMoreReplies()
    await store.openThread(otherRootId)
    more.resolve(postsResponse(rootId, 'Stale root', true))
    await loadingMore

    expect(store.parentPostId).toBe(otherRootId)
    expect(store.replies).toEqual([])
    expect(store.hasMore).toBe(false)
    expect(store.isLoading).toBe(false)
  })

  it('isolates drafts between threads and restores saved drafts', async () => {
    const store = useThreadStore()
    await store.openThread(rootId)
    store.setDraft('draft A')
    await store.openThread(otherRootId)
    expect(store.draft).toBe('')
    store.setDraft('draft B')
    await store.openThread(rootId)
    expect(store.draft).toBe('draft A')
    expect(localStorage.getItem(`thread_draft_${otherRootId}`)).toBe('draft B')

    store.closeThread()
    expect(store.draft).toBe('')
    expect(store.isOpen).toBe(false)
    await store.openThread(rootId)
    expect(store.draft).toBe('draft A')
  })

  it('reuses pending_post_id when retrying a failed reply and keeps the draft', async () => {
    const store = useThreadStore()
    await store.openThread(rootId)
    store.setDraft('Retry me')
    v4Api.post.mockRejectedValueOnce(new Error('send failed'))

    await store.sendReply('Retry me')
    expect(store.replyError).toBe('send failed')
    expect(store.error).toBeNull()
    expect(store.draft).toBe('Retry me')
    const firstPending = v4Api.post.mock.calls[0]![1].pending_post_id
    expect(firstPending).toBeTruthy()

    await store.sendReply('Retry me')
    expect(v4Api.post.mock.calls[1]![1].pending_post_id).toBe(firstPending)
    expect(store.replyError).toBeNull()
    expect(store.draft).toBe('')
    expect(store.replies.map(reply => reply.id)).toEqual([replyId, newReplyId])
    expect(localStorage.getItem(`thread_draft_${rootId}`)).toBeNull()
  })

  it('guards follow without a team and keeps follow errors separate', async () => {
    const store = useThreadStore()
    await store.openThread(rootId)
    teamStore.currentTeamId = null
    channelStore.currentChannel = { id: 'ch-1', team_id: undefined }
    await store.setFollow(true)
    expect(v4Api.put.mock.calls.filter(([url]) => String(url).endsWith('/following'))).toHaveLength(
      0
    )

    teamStore.currentTeamId = 'team-1'
    v4Api.put.mockRejectedValueOnce(new Error('follow denied'))
    await store.setFollow(true)
    expect(store.followError).toBe('follow denied')
    expect(store.error).toBeNull()
    expect(store.isFollowing).toBe(false)

    await store.setFollow(true)
    expect(store.isFollowing).toBe(true)
    expect(store.followError).toBeNull()
    await store.setFollow(false)
    expect(store.isFollowing).toBe(false)

    v4Api.put.mockRejectedValueOnce(new Error('still broken'))
    await store.setFollow(true)
    expect(store.followError).toBe('still broken')
    store.closeThread()
    expect(store.followError).toBeNull()
    expect(store.participants).toEqual([])
    expect(store.isFollowing).toBe(false)
  })

  it('dedupes normalized WS replies, adds participants, and handles deletes', async () => {
    const store = useThreadStore()
    await store.openThread(rootId)

    store.onNewReply({
      ...rawPost(mmNew, 'WS reply', { root_id: mmRoot, user_id: mmUser }),
      username: 'wsAlice',
    } as unknown as Post)
    expect(store.replies.map(reply => reply.id)).toEqual([replyId, newReplyId])
    expect(store.participants.map(participant => participant.id)).toContain(userId)

    store.onNewReply({ id: mmNew, user_id: mmUser } as Post)
    expect(store.replies).toHaveLength(2)
    expect(store.participants.filter(participant => participant.id === userId)).toHaveLength(1)

    store.onPostDeleted(mmNew)
    expect(store.replies.map(reply => reply.id)).toEqual([replyId])
    expect(store.parentPost?.reply_count).toBe(1)

    store.onPostDeleted(mmRoot)
    expect(store.isOpen).toBe(false)
    expect(store.replies).toEqual([])
  })
})
