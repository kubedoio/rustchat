import { beforeEach, describe, expect, it, vi } from 'vitest'
import { searchTeamPosts, getSearchErrorMessage } from './search'
import { v4Api } from './client'
import { HttpError } from './http/errors'

vi.mock('./client', () => ({
  v4Api: {
    post: vi.fn(),
  },
}))

const mockedV4Post = vi.mocked(v4Api.post)

function rawSearchResponse(count: number) {
  const order: string[] = []
  const posts: Record<string, Record<string, unknown>> = {}
  for (let i = 0; i < count; i++) {
    const orderId = `mm-post-${i}`
    order.push(orderId)
    posts[orderId] = {
      id: `post-${i}`,
      channel_id: `channel-${i}`,
      user_id: 'user-1',
      message: `needle result ${i}`,
      create_at: 1700000000000 + i,
    }
  }
  return { order, posts, matches: {}, next_post_id: '', prev_post_id: '' }
}

describe('team search API', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('posts terms/page/per_page to the team-scoped v4 endpoint', async () => {
    mockedV4Post.mockResolvedValue({
      data: rawSearchResponse(2),
      status: 200,
      statusText: 'OK',
      headers: new Headers(),
    })

    const result = await searchTeamPosts('team-1', {
      terms: 'needle',
      page: 2,
      per_page: 5,
    })

    expect(mockedV4Post).toHaveBeenCalledWith('/teams/team-1/posts/search', {
      terms: 'needle',
      page: 2,
      per_page: 5,
    })
    expect(Object.keys(mockedV4Post.mock.calls[0]?.[1] as Record<string, unknown>)).toEqual([
      'terms',
      'page',
      'per_page',
    ])
    expect(result.posts).toHaveLength(2)
    expect(result.posts[0]).toMatchObject({
      id: 'post-0',
      channel_id: 'channel-0',
      user_id: 'user-1',
      message: 'needle result 0',
      created_at: new Date(1700000000000).toISOString(),
    })
    expect(result.has_more).toBe(false)
  })

  it('encodes the team id and reports more pages only when a page is full', async () => {
    mockedV4Post.mockResolvedValue({
      data: rawSearchResponse(2),
      status: 200,
      statusText: 'OK',
      headers: new Headers(),
    })

    await searchTeamPosts('team/with space', { terms: 'needle' })
    const page = await searchTeamPosts('team-1', { terms: 'needle', page: 0, per_page: 2 })

    expect(mockedV4Post).toHaveBeenNthCalledWith(1, '/teams/team%2Fwith%20space/posts/search', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })
    expect(page.has_more).toBe(true)
  })

  it('maps an empty response to an exhausted page', async () => {
    mockedV4Post.mockResolvedValue({
      data: { order: [], posts: {}, matches: {} },
      status: 200,
      statusText: 'OK',
      headers: new Headers(),
    })

    const page = await searchTeamPosts('team-1', { terms: 'missing', page: 1, per_page: 20 })

    expect(page).toMatchObject({ posts: [], page: 1, per_page: 20, has_more: false })
  })

  it('rejects a missing team id without issuing a request', async () => {
    await expect(searchTeamPosts('   ', { terms: 'needle' })).rejects.toThrow(/team/i)
    expect(mockedV4Post).not.toHaveBeenCalled()
  })

  it('maps membership and generic errors to readable search messages', () => {
    expect(
      getSearchErrorMessage(
        new HttpError(403, { error: { message: 'Forbidden: Not a team member' } })
      )
    ).toBe('Not a team member')
    expect(getSearchErrorMessage(new HttpError(429, null))).toContain('Too many searches')
    expect(getSearchErrorMessage(new Error('network down'))).toBe('network down')
  })
})
