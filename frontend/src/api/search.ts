import api from './client'
import type { Post } from './posts'

export interface SearchResult {
  posts: Post[]
  total: number
  page: number
  per_page: number
}

export interface SearchParams {
  q: string
  channel_id?: string
  page?: number
  per_page?: number
}

export const searchApi = {
  search: (params: SearchParams) => api.get<SearchResult>('/search', { params }),
  searchTeam: searchTeamPosts,
}
import { v4Api } from './client'
import { normalizeEntityId } from '../utils/idCompat'
import { isHttpError } from './http/errors'

/** Team-scoped v4 search; manifest `post_search` is partial (terms + page/per_page only). */
export const DEFAULT_SEARCH_PER_PAGE = 20

type PostKey = 'id' | 'channel_id' | 'user_id' | 'message' | 'created_at'
export type TeamSearchPost = Record<PostKey, string>
type PageInfo = Record<'page' | 'per_page', number> & { has_more: boolean }
export type TeamSearchPage = PageInfo & { posts: TeamSearchPost[] }
type V4SearchResponse = { order?: string[]; posts?: Record<string, Record<string, unknown>> }

const asId = (value: unknown) =>
  typeof value === 'string' ? (normalizeEntityId(value) ?? value) : ''

export async function searchTeamPosts(
  teamId: string,
  params: { terms: string; page?: number; per_page?: number }
): Promise<TeamSearchPage> {
  const id = teamId.trim()
  if (!id) throw new Error('A team is required for team-scoped search')
  const page = Math.max(0, params.page ?? 0)
  const perPage = Math.min(200, Math.max(1, params.per_page ?? DEFAULT_SEARCH_PER_PAGE))
  const { data } = await v4Api.post<V4SearchResponse>(
    `/teams/${encodeURIComponent(id)}/posts/search`,
    { terms: params.terms, page, per_page: perPage }
  )
  const raw = data.posts ?? {}
  const order = data.order?.length ? data.order : Object.keys(raw)
  const posts = order.flatMap(orderId => {
    const post = raw[orderId]
    if (!post) return []
    return [
      {
        id: asId(post.id) || normalizeEntityId(orderId) || orderId,
        channel_id: asId(post.channel_id),
        user_id: asId(post.user_id),
        message: typeof post.message === 'string' ? post.message : '',
        created_at: new Date(post.create_at as string | number).toISOString(),
      },
    ]
  })
  return { posts, page, per_page: perPage, has_more: posts.length >= perPage }
}

export function getSearchErrorMessage(error: unknown): string {
  if (!isHttpError(error))
    return error instanceof Error && error.message ? error.message : 'Search failed'
  const data = error.data as { error?: { message?: string }; message?: string } | null
  const message = data?.error?.message ?? data?.message
  if (typeof message === 'string' && message.trim())
    return message.replace(/^(Unauthorized|Forbidden|Bad request|Not found):\s*/i, '')
  if (error.status === 401) return 'Your session has expired. Please sign in again.'
  if (error.status === 403) return 'You do not have access to search this team'
  if (error.status === 404) return 'This team was not found'
  if (error.status === 0) return 'Network error. Please check your connection and try again.'
  if (error.status === 429) return 'Too many searches. Please try again shortly.'
  return 'Search failed'
}
