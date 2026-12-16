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

function response(data: unknown) {
  return { data, status: 200, statusText: 'OK', headers: new Headers() }
}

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
    mockedV4Post.mockResolvedValue(response(rawSearchResponse(2)))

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
    mockedV4Post.mockResolvedValue(response(rawSearchResponse(2)))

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
    mockedV4Post.mockResolvedValue(response({ order: [], posts: {}, matches: {} }))

    const page = await searchTeamPosts('team-1', { terms: 'missing', page: 1, per_page: 20 })

    expect(page).toMatchObject({ posts: [], page: 1, per_page: 20, has_more: false })
  })

  it('uses the order keys and normalizes Mattermost 26-char IDs into UUID fields', async () => {
    const postA = 'y8qihdkta9gpw5njoz6fcu4bex'
    const postB = 'dkta9gpw5njoz6fcu4bexs7rm1'
    const channel = 'gpw5njoz6fcu4bexs7rm13y8qi'
    const user = 'wg3c8i8f63dauk6p7hy1gtm8tr'
    const firstUuid = '01dd5e0d-51c7-ccda-6c49-85fc564f4143'
    const secondUuid = '1aa38f99-b4d8-930b-f8ac-9e8287dba45c'
    const channelUuid = '3369b126-17f1-593d-050f-b748b9640775'
    const userUuid = 'a1b2c3d4-e5f6-4789-abcd-ef0123456789'
    mockedV4Post.mockResolvedValue(
      response({
        order: [postB, postA],
        posts: {
          [postA]: {
            id: postA,
            channel_id: channel,
            user_id: user,
            message: 'first',
            create_at: 1700000000000,
          },
          [postB]: {
            id: postB,
            channel_id: channel,
            user_id: user,
            message: 'second',
            create_at: 1700000000001,
          },
        },
      })
    )

    const page = await searchTeamPosts('team-1', { terms: 'needle' })

    expect(page.posts.map(post => post.message)).toEqual(['second', 'first'])
    expect(page.posts[0]).toMatchObject({
      id: secondUuid,
      channel_id: channelUuid,
      user_id: userUuid,
    })
    expect(page.posts[1]).toMatchObject({
      id: firstUuid,
      channel_id: channelUuid,
      user_id: userUuid,
    })
  })

  it('rejects a missing team id without issuing a request', async () => {
    await expect(searchTeamPosts('   ', { terms: 'needle' })).rejects.toThrow(/team/i)
    expect(mockedV4Post).not.toHaveBeenCalled()
  })

  it('maps empty-body and message errors to readable search messages', () => {
    expect(
      getSearchErrorMessage(
        new HttpError(403, { error: { message: 'Forbidden: Not a team member' } })
      )
    ).toBe('Not a team member')
    expect(
      getSearchErrorMessage(
        new HttpError(401, { error: { message: 'Unauthorized: session expired' } })
      )
    ).toBe('session expired')
    expect(getSearchErrorMessage(new HttpError(401, null))).toBe(
      'Your session has expired. Please sign in again.'
    )
    expect(getSearchErrorMessage(new HttpError(403, null))).toBe(
      'You do not have access to search this team'
    )
    expect(getSearchErrorMessage(new HttpError(404, null))).toBe('This team was not found')
    expect(getSearchErrorMessage(new HttpError(0, null, 'Network error'))).toBe(
      'Network error. Please check your connection and try again.'
    )
    expect(getSearchErrorMessage(new HttpError(429, null))).toContain('Too many searches')
    expect(getSearchErrorMessage(new Error('network down'))).toBe('network down')
    expect(getSearchErrorMessage('unexpected')).toBe('Search failed')
  })
})
