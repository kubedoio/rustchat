// @vitest-environment jsdom

import { beforeEach, describe, expect, it, vi } from 'vitest'

const { v4Api } = vi.hoisted(() => ({ v4Api: { get: vi.fn(), post: vi.fn() } }))
vi.mock('../../../api/client', () => ({ v4Api }))

import { threadService } from './threadService'

const rootId = '11111111-1111-4111-8111-111111111111'
const replyId = '22222222-2222-4222-8222-222222222222'
const fileId = '44444444-4444-4444-8444-444444444444'
const mmRoot = 'nretnretnfytdyetnretnretnr'
const mmReply = 'retnretnrjbnfytnretnretnre'
const mmChannel = 'ikikikikijfkinikikikikikie'
const channelId = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
const baseTime = 1700000000000

describe('threadService v4 normalization', () => {
  beforeEach(() => vi.clearAllMocks())

  it('normalizes Mattermost post IDs, map keys, order, timestamps, and metadata files', async () => {
    v4Api.get.mockResolvedValue({
      data: {
        order: [mmRoot, mmReply],
        posts: {
          [mmRoot]: {
            id: mmRoot,
            channel_id: mmChannel,
            user_id: 'u-1',
            message: 'Root',
            create_at: baseTime,
            update_at: baseTime,
            root_id: '',
          },
          [mmReply]: {
            id: mmReply,
            channel_id: mmChannel,
            user_id: 'u-1',
            message: 'Reply',
            create_at: baseTime + 1000,
            update_at: baseTime + 2500,
            root_id: mmRoot,
            pending_post_id: 'client-1',
            metadata: {
              files: [{ id: fileId, name: 'photo.png', mime_type: 'image/png', size: 12 }],
            },
          },
        },
      },
    })

    const result = await threadService.getThread(rootId, { limit: 50 })

    expect(v4Api.get).toHaveBeenCalledWith(`/posts/${rootId}/thread?limit=50`)
    expect(result.order).toEqual([rootId, replyId])
    expect(Object.keys(result.posts).sort()).toEqual([replyId, rootId].sort())
    const parent = result.posts[rootId]!
    expect(parent).toMatchObject({ id: rootId, channel_id: channelId, root_post_id: undefined })
    expect(parent.created_at).toBe(new Date(baseTime).toISOString())
    const reply = result.posts[replyId]!
    expect(reply).toMatchObject({
      id: replyId,
      channel_id: channelId,
      root_post_id: rootId,
      client_msg_id: 'client-1',
      created_at: new Date(baseTime + 1000).toISOString(),
      updated_at: new Date(baseTime + 2500).toISOString(),
      files: [{ id: fileId, url: `/api/v4/files/${fileId}`, name: 'photo.png' }],
    })
  })

  it('sends pending_post_id and normalizes the created reply', async () => {
    v4Api.post.mockResolvedValue({
      data: {
        id: mmReply,
        channel_id: mmChannel,
        user_id: 'u-1',
        message: 'Hello',
        create_at: baseTime,
        update_at: baseTime,
        root_id: mmRoot,
        pending_post_id: 'client-2',
      },
    })

    const reply = await threadService.sendReply(channelId, rootId, 'Hello', ['f-1'], 'client-2')

    expect(v4Api.post).toHaveBeenCalledWith('/posts', {
      channel_id: channelId,
      root_id: rootId,
      parent_id: rootId,
      message: 'Hello',
      file_ids: ['f-1'],
      pending_post_id: 'client-2',
    })
    expect(reply).toMatchObject({
      id: replyId,
      channel_id: channelId,
      root_post_id: rootId,
      client_msg_id: 'client-2',
      created_at: new Date(baseTime).toISOString(),
    })
  })
})
