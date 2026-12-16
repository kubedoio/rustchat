import { log } from '@/utils/log'
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { Post } from '../../../api/posts'
import { threadsApi, type ThreadParticipant } from '../../../api/threads'
import { getApiErrorMessage } from '../../../core/errors/errorUtils'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useTeamStore } from '@/features/teams/stores/teamStore'

export interface ThreadState {
  isOpen: boolean
  parentPostId: string | null
  parentPost: Post | null
  replies: Post[]
  hasMore: boolean
  cursor: string | null
  isLoading: boolean
  isSending: boolean
  draft: string
}

export const useThreadStore = defineStore('thread', () => {
  // State
  const isOpen = ref(false)
  const parentPostId = ref<string | null>(null)
  const parentPost = ref<Post | null>(null)
  const replies = ref<Post[]>([])
  const participants = ref<ThreadParticipant[]>([])
  const isFollowing = ref(false)
  const isUpdatingFollow = ref(false)
  const hasMore = ref(false)
  const cursor = ref<string | null>(null)
  const isLoading = ref(false)
  const isSending = ref(false)
  const draft = ref('')
  const error = ref<string | null>(null)
  const replyError = ref<string | null>(null)

  // Getters
  const replyCount = computed(() => replies.value.length)

  // Actions
  async function openThread(postId: string): Promise<void> {
    if (parentPostId.value === postId && isOpen.value) return

    isOpen.value = true
    parentPostId.value = postId
    parentPost.value = null
    isLoading.value = true
    replies.value = []
    participants.value = []
    isFollowing.value = false
    error.value = null
    replyError.value = null
    const team = useTeamStore().currentTeamId || useChannelStore().currentChannel?.team_id

    try {
      const [postsResponse, detailResponse] = await Promise.all([
        threadsApi.getPostsThread(postId, { limit: 50 }),
        team ? threadsApi.get(postId, team).catch(() => null) : Promise.resolve(null),
      ])
      const response = postsResponse.data
      const detail = detailResponse?.data || null
      isFollowing.value = Boolean(detail?.is_following)
      parentPost.value = response.posts[postId] || null
      replies.value = response.order
        .filter(id => id !== postId)
        .map(id => response.posts[id])
        .filter((post): post is Post => post !== undefined)
      cursor.value = response.next_cursor || null
      hasMore.value = !!response.next_cursor
      participants.value = detail?.participants?.length
        ? detail.participants
        : [parentPost.value, ...replies.value]
            .filter((post): post is Post => !!post)
            .filter((post, i, all) => all.findIndex(p => p.user_id === post.user_id) === i)
            .map(post => ({ id: post.user_id }))

      const savedDraft = localStorage.getItem(`thread_draft_${postId}`)
      if (savedDraft) draft.value = savedDraft
    } catch (loadError) {
      log.error('Failed to load thread:', loadError)
      error.value = getApiErrorMessage(loadError) || 'Failed to load thread'
    } finally {
      isLoading.value = false
    }
  }

  function closeThread(): void {
    if (parentPostId.value && draft.value.trim()) {
      localStorage.setItem(`thread_draft_${parentPostId.value}`, draft.value)
    }
    isOpen.value = false
    parentPostId.value = null
    parentPost.value = null
    replies.value = []
    hasMore.value = false
    cursor.value = null
    draft.value = ''
  }

  async function loadMoreReplies(): Promise<void> {
    if (!parentPostId.value || !cursor.value || isLoading.value) return
    isLoading.value = true
    try {
      const response = (
        await threadsApi.getPostsThread(parentPostId.value, {
          cursor: cursor.value,
          limit: 50,
        })
      ).data
      const newReplies = response.order
        .filter(id => id !== parentPostId.value)
        .map(id => response.posts[id])
        .filter((post): post is Post => post !== undefined)
      replies.value.push(...newReplies)
      cursor.value = response.next_cursor || null
      hasMore.value = !!response.next_cursor
    } catch (error) {
      log.error('Failed to load more replies:', error)
    } finally {
      isLoading.value = false
    }
  }

  async function sendReply(message: string, _fileIds: string[] = []): Promise<void> {
    if (!parentPostId.value || !parentPost.value || isSending.value || !message.trim()) return
    isSending.value = true
    replyError.value = null
    try {
      const { data: reply } = await threadsApi.reply({
        channel_id: parentPost.value.channel_id,
        root_id: parentPostId.value,
        message: message.trim(),
        pending_post_id: crypto.randomUUID(),
      })
      if (!replies.value.some(r => r.id === reply.id)) replies.value.push(reply)
      draft.value = ''
      localStorage.removeItem(`thread_draft_${parentPostId.value}`)
      if (parentPost.value) {
        parentPost.value.reply_count = (parentPost.value.reply_count || 0) + 1
      }
    } catch (sendError) {
      log.error('Failed to send reply:', sendError)
      replyError.value = getApiErrorMessage(sendError) || 'Failed to send reply'
    } finally {
      isSending.value = false
    }
  }

  async function setFollow(following: boolean): Promise<void> {
    const rootId = parentPostId.value
    const team = useTeamStore().currentTeamId || useChannelStore().currentChannel?.team_id
    if (!rootId || !team || isUpdatingFollow.value) return
    isUpdatingFollow.value = true
    error.value = null
    try {
      const response = following
        ? await threadsApi.follow(rootId, team)
        : await threadsApi.unfollow(rootId, team)
      isFollowing.value = response?.data?.is_following ?? following
    } catch (followError) {
      error.value = getApiErrorMessage(followError) || 'Failed to update follow state'
      log.error('Failed to update thread follow state:', followError)
    } finally {
      isUpdatingFollow.value = false
    }
  }

  function setDraft(value: string): void {
    draft.value = value
    if (parentPostId.value) {
      localStorage.setItem(`thread_draft_${parentPostId.value}`, value)
    }
  }

  // WebSocket event handlers
  function onNewReply(post: Post): void {
    // Only add if not already present (avoid duplicates)
    const exists = replies.value.some(r => r.id === post.id)
    if (!exists) {
      replies.value.push(post)
      // Update reply count on parent post
      if (parentPost.value) {
        parentPost.value.reply_count = (parentPost.value.reply_count || 0) + 1
      }
    }
  }

  function onPostDeleted(postId: string): void {
    const index = replies.value.findIndex(r => r.id === postId)
    if (index !== -1) {
      replies.value.splice(index, 1)
      // Update reply count on parent post
      if (parentPost.value) {
        parentPost.value.reply_count = Math.max(0, (parentPost.value.reply_count || 0) - 1)
      }
    }
    // If the parent post itself was deleted, close the thread
    if (parentPostId.value === postId) {
      closeThread()
    }
  }

  return {
    isOpen,
    parentPostId,
    parentPost,
    replies,
    participants,
    isFollowing,
    isUpdatingFollow,
    hasMore,
    cursor,
    isLoading,
    isSending,
    draft,
    error,
    replyError,
    replyCount,
    openThread,
    closeThread,
    loadMoreReplies,
    sendReply,
    setFollow,
    setDraft,
    onNewReply,
    onPostDeleted,
  }
})
