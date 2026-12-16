<script setup lang="ts">
import { ref, reactive, watch, computed, onMounted, onUnmounted } from 'vue'
import { Send, MessageSquare } from 'lucide-vue-next'
import { format } from 'date-fns'
import {
  postToMessage,
  useMessageStore,
  type Message,
} from '@/features/messages/stores/messageStore'
import { useThreadStore } from '@/features/messages/stores/threadStore'
import { useUIStore } from '../../features/ui/stores/uiStore'
import { useAuthStore } from '../../features/auth/stores/authStore'
import { useTeamStore } from '@/features/teams/stores/teamStore'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useWebSocket } from '../../composables/useWebSocket'
import RcAvatar from '../ui/RcAvatar.vue'
import FilePreview from '../atomic/FilePreview.vue'
import ImageGallery from '../atomic/ImageGallery.vue'
import type { FileUploadResponse } from '../../api/files'
import { threadsApi } from '../../api/threads'
import { normalizeThreadPost } from '@/features/messages/services/threadService'
import { normalizeIdsDeep } from '@/utils/idCompat'
import { useMarkdownRenderer } from '../../composables/useMarkdownRenderer'

const store = useThreadStore()
const messageStore = useMessageStore()
const uiStore = useUIStore()
const authStore = useAuthStore()
const teamStore = useTeamStore()
const channelStore = useChannelStore()
const tid = computed(() => teamStore.currentTeamId || channelStore.currentChannel?.team_id)
const { onEvent, offEvent } = useWebSocket()
const { renderMarkdown } = useMarkdownRenderer()

const replyContent = computed({ get: () => store.draft, set: v => store.setDraft(v) })
// prettier-ignore
const ls = reactive({ items: [] as any[], loading: false, error: null as string | null })

// Gallery state
const showGallery = ref(false)
const galleryInitialIndex = ref(0)
const galleryCurrentImages = ref<FileUploadResponse[]>([])

function openGallery(file: FileUploadResponse, allFiles: FileUploadResponse[]) {
  const images = allFiles.filter(f => f.mime_type.startsWith('image/'))
  const index = images.findIndex(f => f.id === file.id)
  if (index !== -1) {
    galleryCurrentImages.value = images
    galleryInitialIndex.value = index
    showGallery.value = true
  }
}

// prettier-ignore
const pName = (p: any) => p.username || p.nickname || teamStore.members.find((m: any) => m.user_id === p.id)?.username || (p.id === authStore.user?.id ? authStore.user?.username || 'You' : 'Unknown')
const label = (t: any) =>
  `${t.post?.message || 'Thread'} — ${t.participants.map(pName).join(', ')} · ${t.reply_count}`

function toDisplay(post: any) {
  const msg = postToMessage(post)
  const p = store.participants.find(p => p.id === msg.userId)
  if (p) msg.username = pName(p)
  return msg
}

const parentMessage = computed(() => {
  return store.parentPost ? toDisplay(store.parentPost) : null
})
const replies = computed(() => {
  const rootId = store.parentPostId || uiStore.rhsContextId
  const pending = rootId ? messageStore.repliesByThread?.[rootId] || [] : []
  const pendingById = new Map<string, Message>()
  for (const message of pending) {
    pendingById.set(message.id, message)
    if (message.clientMsgId) pendingById.set(message.clientMsgId, message)
  }
  const seen = new Set<string>()
  const merged = store.replies.map(post => {
    const message = toDisplay(post)
    const local =
      pendingById.get(message.id) ||
      (message.clientMsgId ? pendingById.get(message.clientMsgId) : undefined)
    const display =
      local?.status && local.status !== 'delivered'
        ? {
            ...message,
            status: local.status,
            clientMsgId: local.clientMsgId ?? message.clientMsgId,
            pendingFileIds: local.pendingFileIds,
          }
        : message
    seen.add(display.id)
    if (display.clientMsgId) seen.add(display.clientMsgId)
    return display
  })
  for (const message of pending) {
    const isPending =
      message.status === 'sending' || message.status === 'queued' || message.status === 'failed'
    if (
      !isPending ||
      seen.has(message.id) ||
      (message.clientMsgId && seen.has(message.clientMsgId))
    )
      continue
    const participant = store.participants.find(p => p.id === message.userId)
    merged.push(participant ? { ...message, username: pName(participant) } : message)
    seen.add(message.id)
    if (message.clientMsgId) seen.add(message.clientMsgId)
  }
  return merged
})

// prettier-ignore
async function loadList() {
  if (!tid.value) return
  // Initial page only (page 0, 50 items); list pagination UI is not implemented yet.
  ls.loading = true; ls.error = null
  try { ls.items = (await threadsApi.list(tid.value, { page: 0, per_page: 50 })).data?.threads.map(t => normalizeIdsDeep(t)) || [] }
  catch (e) { ls.error = (e as Error).message || 'Failed to load threads' } finally { ls.loading = false }
}

// prettier-ignore
const openThread = (t: any) => { if (t.post?.channel_id) channelStore.selectChannel(t.post.channel_id); uiStore.openRhs('thread', t.id) }
// prettier-ignore
const retryLoad = () => { const id = uiStore.rhsContextId || store.parentPostId; if (id) void store.openThread(id) }
// prettier-ignore
const handlePosted = (data: unknown) => { const post = parseWsPost(data); if (!post || post.root_post_id !== store.parentPostId || post.channel_id !== store.parentPost?.channel_id) return; store.onNewReply(post) }
// prettier-ignore
const handleDeleted = (data: unknown) => { const post = parseWsPost(data); if (post) store.onPostDeleted(post.id) }

watch(
  () => [uiStore.rhsContextId, uiStore.rhsView] as const,
  ([id, view]) => {
    if (view !== 'thread') return store.closeThread()
    if (id) return void store.openThread(id)
    store.closeThread()
    void loadList()
  },
  { immediate: true }
)
watch(tid, () => !uiStore.rhsContextId && uiStore.rhsView === 'thread' && void loadList())

// prettier-ignore
function parseWsPost(data: any): any {
  let raw = data?.post ?? data
  if (typeof raw === 'string') { try { raw = JSON.parse(raw) } catch { return null } }
  raw = raw?.id ? raw : raw?.post_id ? { ...raw, id: raw.post_id } : raw
  if (!raw?.id) return null
  const post = normalizeThreadPost(raw)
  return data?.sender_name && !post.username ? { ...post, username: data.sender_name } : post
}

// prettier-ignore
onMounted(() => { onEvent('posted', handlePosted); onEvent('post_deleted', handleDeleted) })
// prettier-ignore
onUnmounted(() => { offEvent('posted', handlePosted); offEvent('post_deleted', handleDeleted); store.closeThread() })

async function sendReply() {
  if (!replyContent.value.trim() || !parentMessage.value) return
  await store.sendReply(replyContent.value)
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    sendReply()
  }
}
</script>

<template>
  <!-- prettier-ignore -->
  <div v-if="!uiStore.rhsContextId" data-testid="thread-list-panel" :aria-busy="ls.loading" class="flex-1 min-h-0 overflow-y-auto p-3">
    <p v-if="ls.loading" role="status">Loading threads...</p>
    <p v-else-if="ls.error" role="alert" class="text-danger">{{ ls.error }}</p>
    <p v-else-if="!ls.items.length">No followed threads yet.</p>
    <button v-for="t in ls.items" v-else :key="t.id" :data-thread-id="t.id" class="min-h-11 w-full rounded-lg border border-border-dim p-3 text-left" @click="openThread(t)">{{ label(t) }}</button>
  </div>
  <!-- prettier-ignore -->
  <div v-else-if="parentMessage || store.isLoading || store.error" class="flex-1 flex flex-col min-h-0 bg-surface">
    <!-- Thread Header (Simplified since RightSidebar provides the main header) -->
    <!-- Parent Message -->
    <div v-if="parentMessage" class="p-5 border-b border-border-dim bg-surface-dim/30">
      <div class="flex items-start space-x-3">
        <RcAvatar
          :user-id="parentMessage.userId"
          :username="parentMessage.username"
          :src="parentMessage.avatarUrl"
          size="md"
          class="w-10 h-10 rounded-lg shrink-0 mt-0.5"
        />
        <div class="flex-1 min-w-0">
          <div class="flex items-baseline space-x-2 mb-1">
            <span class="font-bold text-[15px] text-gray-900 leading-tight">{{
              parentMessage.username
            }}</span>
            <span class="text-[11px] text-gray-500 font-medium">{{
              format(new Date(parentMessage.timestamp), 'MMM d, h:mm a')
            }}</span>
          </div>
          <div
            class="text-[15px] text-gray-800 leading-relaxed markdown-content"
            v-html="renderMarkdown(parentMessage.content, authStore.user?.username || undefined)"
          ></div>

          <!-- Parent Files -->
          <div
            v-if="parentMessage.files && parentMessage.files.length > 0"
            class="mt-4 flex flex-wrap gap-2"
          >
            <template v-for="file in parentMessage.files" :key="file.id">
              <FilePreview
                :file="file"
                @preview="f => openGallery(f, parentMessage!.files || [])"
              />
            </template>
          </div>
        </div>
      </div>
    </div>

    <!-- prettier-ignore -->
    <div v-if="store.participants.length" data-testid="thread-participants" class="flex gap-2 p-2">
      <span class="flex-1 truncate">{{ store.participants.map(pName).join(', ') }}</span>
      <button data-testid="thread-follow-toggle" class="min-h-11 min-w-11 px-3" :aria-pressed="store.isFollowing" :disabled="store.isUpdatingFollow || !tid || !!store.detailError" :title="!tid ? 'No team available' : store.detailError ? store.detailError : undefined" @click="store.setFollow(!store.isFollowing)">{{ !tid ? 'No team' : store.detailError ? 'Unavailable' : store.isFollowing ? 'Following' : 'Follow' }}</button>
    </div>
    <p v-if="store.followError || store.detailError" role="alert" class="p-2 text-danger">{{ store.detailError || store.followError }} <button v-if="store.detailError" class="min-h-11 min-w-11 underline" @click="retryLoad">Retry</button></p>
    <!-- prettier-ignore -->
    <p v-if="store.error" role="alert" class="p-2 text-danger">{{ store.error }} <button class="min-h-11 min-w-11 underline" @click="retryLoad">Retry</button></p>

    <!-- Replies Count -->
    <div
      v-if="replies.length > 0"
      class="px-5 py-3 border-b border-border-dim text-[11px] font-bold text-gray-500 uppercase tracking-widest bg-surface/50"
    >
      {{ replies.length }} {{ replies.length === 1 ? 'reply' : 'replies' }}
    </div>

    <!-- Replies List -->
    <div class="flex-1 overflow-y-auto p-5 space-y-6 custom-scrollbar">
      <div v-if="store.isLoading" role="status" class="text-center py-10 text-gray-500">
        <div
          class="animate-spin w-6 h-6 border-2 border-primary border-t-transparent rounded-full mx-auto mb-3"
        ></div>
        <p class="text-xs font-medium uppercase tracking-wider">Loading replies...</p>
      </div>

      <div v-else-if="!store.error && replies.length === 0" class="text-center py-12">
        <div
          class="w-16 h-16 bg-surface-dim rounded-full flex items-center justify-center mx-auto mb-4 border border-border-dim"
        >
          <MessageSquare class="w-8 h-8 text-gray-400" />
        </div>
        <p class="text-[15px] font-semibold text-gray-700">No replies yet.</p>
        <p class="text-xs text-gray-500 mt-1">Be the first to share your thoughts!</p>
      </div>

      <div
        v-for="reply in replies"
        v-else
        :key="reply.id"
        :data-message-id="reply.id"
        class="flex items-start space-x-3 group relative transition-all"
      >
        <RcAvatar
          :user-id="reply.userId"
          :username="reply.username"
          :src="reply.avatarUrl"
          size="sm"
          class="w-8 h-8 rounded-md shrink-0 mt-0.5"
        />
        <div class="flex-1 min-w-0">
          <div class="flex items-baseline space-x-2 mb-0.5">
            <span class="font-bold text-sm text-gray-900 leading-tight">{{ reply.username }}</span>
            <span class="text-[10px] text-gray-500 font-medium">{{
              format(new Date(reply.timestamp), 'h:mm a')
            }}</span>
          </div>
          <div
            class="text-[14px] text-gray-700 leading-normal markdown-content"
            v-html="renderMarkdown(reply.content, authStore.user?.username || undefined)"
          ></div>

          <!-- Reply Files -->
          <div v-if="reply.files && reply.files.length > 0" class="mt-3 flex flex-wrap gap-2">
            <template v-for="file in reply.files" :key="file.id">
              <FilePreview :file="file" @preview="f => openGallery(f, reply.files || [])" />
            </template>
          </div>

          <!-- Reply Delivery Status -->
          <div
            v-if="reply.status === 'queued' || reply.status === 'failed'"
            class="mt-1 flex items-center gap-2"
          >
            <span
              :data-testid="`thread-reply-status-${reply.status}`"
              class="text-[10px] font-medium"
              :class="reply.status === 'queued' ? 'text-warning' : 'text-danger'"
              >{{ reply.status === 'queued' ? 'Queued' : 'Failed' }}</span
            >
            <button
              v-if="reply.status === 'failed' && reply.clientMsgId"
              data-testid="thread-reply-retry-button"
              aria-label="Retry sending reply"
              class="inline-flex items-center justify-center min-h-11 min-w-11 px-2 text-[11px] font-semibold text-danger underline"
              @click.stop="messageStore.retryMessage(reply.clientMsgId || reply.id)"
            >
              Retry
            </button>
          </div>
        </div>
      </div>
      <!-- prettier-ignore -->
      <button v-if="store.hasMore" type="button" data-testid="load-more-replies" class="min-h-11 w-full rounded-lg border border-border-dim p-3" :disabled="store.isLoading" :aria-busy="store.isLoading" @click="store.loadMoreReplies()">{{ store.isLoading ? 'Loading...' : 'Load more replies' }}</button>
    </div>

    <!-- Reply Composer -->
    <div class="p-4 border-t border-border-dim bg-surface-dim/30">
      <!-- prettier-ignore -->
      <p v-if="store.replyError" role="alert" class="mb-2 text-danger">{{ store.replyError }} <button class="min-h-11 min-w-11 underline" @click="sendReply">Retry</button></p>
      <p v-if="store.isSending" aria-live="polite" class="mb-1 text-xs">Sending...</p>
      <div
        class="flex items-end space-x-2 bg-surface border border-border-dim rounded-xl focus-within:ring-2 focus-within:ring-primary/40 focus-within:border-primary/50 transition-all p-1.5 shadow-sm"
      >
        <textarea
          v-model="replyContent"
          rows="2"
          aria-label="Reply to thread"
          class="flex-1 px-3 py-2 bg-transparent text-gray-900 resize-none border-none focus:ring-0 text-[14px] scrollbar-none"
          placeholder="Reply to thread..."
          @keydown="handleKeydown"
        ></textarea>
        <!-- prettier-ignore -->
        <button type="button" aria-label="Send reply" :aria-busy="store.isSending" :disabled="!replyContent.trim() || store.isSending"
          class="mb-1 mr-1 flex min-h-11 min-w-11 items-center justify-center rounded-lg bg-primary p-2.5 text-brand-foreground shadow-lg shadow-primary/20 transition-all hover:bg-brand-hover active:scale-95 disabled:cursor-not-allowed disabled:opacity-50"
          @click="sendReply"><Send class="w-4 h-4" /></button>
      </div>
    </div>

    <!-- Image Gallery Lightbox -->
    <Teleport to="body">
      <ImageGallery
        v-if="showGallery"
        :images="galleryCurrentImages"
        :initial-index="galleryInitialIndex"
        @close="showGallery = false"
      />
    </Teleport>
  </div>
</template>
