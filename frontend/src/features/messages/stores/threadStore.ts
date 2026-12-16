import { log } from '@/utils/log'
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { Post } from '../../../api/posts'
import { threadsApi, type Thread } from '../../../api/threads'
import { threadService } from '../services/threadService'
import { getApiErrorMessage } from '../../../core/errors/errorUtils'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useTeamStore } from '@/features/teams/stores/teamStore'
import { normalizeEntityId as nid, normalizeIdsDeep } from '@/utils/idCompat'

export interface ThreadState {
  isOpen: boolean
  parentPostId: string | null
  parentPost: Post | null
  replies: Post[]
  participants: Thread['participants']
  isFollowing: boolean
  isUpdatingFollow: boolean
  hasMore: boolean
  cursor: string | null
  isLoading: boolean
  isSending: boolean
  draft: string
  error: string | null
  replyError: string | null
  followError: string | null
  detailError: string | null
}

export const useThreadStore = defineStore('thread', () => {
  // State
  const isOpen = ref(false)
  const parentPostId = ref<string | null>(null)
  const parentPost = ref<Post | null>(null)
  const replies = ref<Post[]>([])
  // prettier-ignore
  const participants = ref<Thread['participants']>([]), isFollowing = ref(false), isUpdatingFollow = ref(false)
  const hasMore = ref(false)
  const cursor = ref<string | null>(null)
  const isLoading = ref(false)
  const isSending = ref(false)
  const draft = ref('')
  // prettier-ignore
  const error = ref<string | null>(null), replyError = ref<string | null>(null), followError = ref<string | null>(null), detailError = ref<string | null>(null)

  let loadToken = 0
  let pendingReply: { rootId: string; message: string; id: string } | null = null
  const teamId = () => useTeamStore().currentTeamId || useChannelStore().currentChannel?.team_id

  // Getters
  const replyCount = computed(() => replies.value.length)

  // Actions
  async function openThread(postId: string): Promise<void> {
    postId = nid(postId) ?? postId
    const same = isOpen.value && parentPostId.value === postId
    if (same && !error.value && !detailError.value && (parentPost.value || isLoading.value)) return
    if (isOpen.value) closeThread()
    const token = ++loadToken
    isOpen.value = true
    parentPostId.value = postId
    isLoading.value = true
    replies.value = []
    const team = teamId()

    try {
      const response = await threadService.getThread(postId, { limit: 50 })
      if (token !== loadToken) return
      // prettier-ignore
      const detail = team ? await threadsApi.get(postId, team).then(r => r.data).catch(e => { if (token === loadToken) detailError.value = getApiErrorMessage(e) || 'Failed to load follow state'; return null }) : null
      if (token !== loadToken) return
      isFollowing.value = Boolean(detail?.is_following)
      parentPost.value = response.posts[postId] || null
      replies.value = response.order
        .filter(id => id !== postId)
        .map(id => response.posts[id])
        .filter((post): post is Post => post !== undefined)
      cursor.value = response.next_cursor || null
      hasMore.value = !!response.next_cursor
      // prettier-ignore
      participants.value = normalizeIdsDeep(detail?.participants?.length ? detail.participants : [...new Set([parentPost.value, ...replies.value].filter((p): p is Post => !!p).map(p => p.user_id))].map(id => ({ id })))

      const savedDraft = localStorage.getItem(`thread_draft_${postId}`)
      if (savedDraft) draft.value = savedDraft
      // Backend mark-read upserts thread_memberships with following=true (known gap).
      if (team) threadsApi.markAsRead(postId, team).catch(e => log.error('mark read failed:', e))
    } catch (loadError) {
      if (token !== loadToken) return
      log.error('Failed to load thread:', loadError)
      error.value = getApiErrorMessage(loadError) || 'Failed to load thread'
    } finally {
      if (token === loadToken) isLoading.value = false
    }
  }

  function closeThread(): void {
    if (parentPostId.value && draft.value.trim()) {
      localStorage.setItem(`thread_draft_${parentPostId.value}`, draft.value)
    }
    loadToken++
    isLoading.value = false
    isOpen.value = false
    parentPostId.value = null
    parentPost.value = null
    replies.value = []
    participants.value = []
    isFollowing.value = false
    error.value = replyError.value = followError.value = detailError.value = null
    hasMore.value = false
    cursor.value = null
    draft.value = ''
  }

  async function loadMoreReplies(): Promise<void> {
    if (!parentPostId.value || !cursor.value || isLoading.value) return
    const rootId = parentPostId.value
    isLoading.value = true
    try {
      const response = await threadService.getThread(parentPostId.value, {
        cursor: cursor.value,
        limit: 50,
      })
      if (parentPostId.value !== rootId) return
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
      if (parentPostId.value === rootId) isLoading.value = false
    }
  }

  async function sendReply(message: string, fileIds: string[] = []): Promise<void> {
    if (!parentPostId.value || !parentPost.value || isSending.value || !message.trim()) return
    const rootId = parentPostId.value
    const text = message.trim()
    // prettier-ignore
    if (!pendingReply || pendingReply.rootId !== rootId || pendingReply.message !== text) pendingReply = { rootId, message: text, id: crypto.randomUUID() }
    isSending.value = true
    replyError.value = null
    try {
      const reply = await threadService.sendReply(
        parentPost.value.channel_id,
        parentPostId.value,
        text,
        fileIds,
        pendingReply.id
      )
      pendingReply = null
      if (parentPostId.value !== rootId) return
      onNewReply(reply)
      draft.value = ''
      localStorage.removeItem(`thread_draft_${parentPostId.value}`)
    } catch (error) {
      log.error('Failed to send reply:', error)
      if (parentPostId.value === rootId)
        replyError.value = getApiErrorMessage(error) || 'Failed to send reply'
    } finally {
      isSending.value = false
    }
  }

  // prettier-ignore
  async function setFollow(following: boolean): Promise<void> {
    const rootId = parentPostId.value, team = teamId()
    if (!rootId || !team || isUpdatingFollow.value || detailError.value) return
    isUpdatingFollow.value = true; followError.value = null
    try { const res = following ? await threadsApi.follow(rootId, team) : await threadsApi.unfollow(rootId, team); if (parentPostId.value === rootId) isFollowing.value = res?.data?.is_following ?? following }
    catch (error) { if (parentPostId.value === rootId) followError.value = getApiErrorMessage(error) || 'Failed to update follow state' } finally { isUpdatingFollow.value = false }
  }

  function setDraft(value: string): void {
    draft.value = value
    if (parentPostId.value) {
      localStorage.setItem(`thread_draft_${parentPostId.value}`, value)
    }
  }

  // WebSocket event handlers
  function onNewReply(post: Post): void {
    const id = nid(post.id) ?? post.id
    // Only add if not already present (avoid duplicates)
    const exists = replies.value.some(r => r.id === id || r.id === post.id)
    if (!exists) {
      replies.value.push({ ...post, id })
      // Update reply count on parent post
      if (parentPost.value) {
        parentPost.value.reply_count = (parentPost.value.reply_count || 0) + 1
      }
      // prettier-ignore
      const userId = post.user_id ? (nid(post.user_id) ?? post.user_id) : ''
      if (userId && !participants.value.some(p => p.id === userId))
        participants.value.push({ id: userId, username: post.username })
    }
  }

  function onPostDeleted(postId: string): void {
    postId = nid(postId) ?? postId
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
    followError,
    detailError,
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
