import { v4Api as api } from '../../../api/client'
import { postsApi, type Post } from '../../../api/posts'
import { AppError } from '../../../core/errors/AppError'
import { normalizeEntityId, normalizeIdsDeep } from '../../../utils/idCompat'

export interface ThreadQueryParams {
  cursor?: string
  limit?: number
}

export interface ThreadResponse {
  order: string[]
  posts: Record<string, Post>
  next_cursor?: string
}

const nid = (id: string) => normalizeEntityId(id) ?? id
// prettier-ignore
export function normalizeThreadPost(raw: any): Post {
  const p = normalizeIdsDeep(raw), created = new Date(p.create_at ?? p.created_at ?? Date.now()).toISOString()
  const files = p.files ?? p.metadata?.files?.map((f: any) => ({ ...f, url: f.url || `/api/v4/files/${f.id}` }))
  return { ...p, root_post_id: p.root_post_id || p.root_id || undefined, client_msg_id: p.client_msg_id ?? p.pending_post_id, created_at: created, updated_at: new Date(p.update_at ?? created).toISOString(), files } as Post
}

export const threadService = {
  /**
   * Fetch a thread with parent post and replies
   */
  async getThread(postId: string, params: ThreadQueryParams = {}): Promise<ThreadResponse> {
    try {
      const query = new URLSearchParams()
      if (params.cursor) query.set('cursor', params.cursor)
      if (params.limit) query.set('limit', params.limit.toString())

      const queryString = query.toString()
      const url = `/posts/${postId}/thread${queryString ? `?${queryString}` : ''}`

      const response = await api.get<ThreadResponse>(url)
      const data = response.data
      // prettier-ignore
      const posts = Object.fromEntries(Object.entries(data.posts || {}).map(([id, post]) => [nid(id), normalizeThreadPost(post)]))
      return { ...data, order: (data.order || []).map(nid), posts }
    } catch (error) {
      throw new AppError(
        error instanceof Error ? error.message : 'Failed to fetch thread',
        'NETWORK_ERROR',
        true
      )
    }
  },

  /**
   * Send a reply to a thread
   */
  async sendReply(
    channelId: string,
    rootId: string,
    message: string,
    fileIds: string[] = [],
    pendingPostId = ''
  ): Promise<Post> {
    try {
      const response = await api.post<Post>('/posts', {
        channel_id: channelId,
        root_id: rootId,
        parent_id: rootId,
        message,
        file_ids: fileIds,
        pending_post_id: pendingPostId,
      })
      return normalizeThreadPost(response.data)
    } catch (error) {
      throw new AppError(
        error instanceof Error ? error.message : 'Failed to send reply',
        'NETWORK_ERROR',
        true
      )
    }
  },

  /**
   * Get thread using postsApi (alternative method)
   * Returns array of posts instead of ThreadResponse format
   */
  async getThreadPosts(postId: string): Promise<Post[]> {
    try {
      const response = await postsApi.getThread(postId)
      return response.data.order
        .map(id => response.data.posts[id])
        .filter((post): post is Post => post !== undefined)
    } catch (error) {
      throw new AppError(
        error instanceof Error ? error.message : 'Failed to fetch thread posts',
        'NETWORK_ERROR',
        true
      )
    }
  },
}
