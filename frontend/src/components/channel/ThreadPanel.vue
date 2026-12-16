<script setup lang="ts">
import { log } from '@/utils/log'
import { ref, watch, computed, onMounted, onUnmounted } from 'vue'
import { Send, MessageSquare } from 'lucide-vue-next'
import { format } from 'date-fns'
import { postToMessage } from '@/features/messages/stores/messageStore'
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
import type { Post } from '../../api/posts'
import ThreadListPanel from './ThreadListPanel.vue'
import { threadsApi } from '../../api/threads'
import { useMarkdownRenderer } from '../../composables/useMarkdownRenderer'

const threadStore = useThreadStore()
const uiStore = useUIStore()
const authStore = useAuthStore()
const teamStore = useTeamStore()
const channelStore = useChannelStore()

const { onEvent, offEvent } = useWebSocket()
const { renderMarkdown } = useMarkdownRenderer()

const replyContent = computed({
  get: () => threadStore.draft,
  set: value => threadStore.setDraft(value),
})
const loading = ref(false)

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

function toDisplay(post: Post) {
  const message = postToMessage(post)
  const participant = threadStore.participants.find(p => p.id === message.userId)
  if (participant?.username) message.username = participant.username
  return message
}

const parentMessage = computed(() =>
  threadStore.parentPost ? toDisplay(threadStore.parentPost) : null
)
const replies = computed(() => threadStore.replies.map(toDisplay))

watch(
  () =>
    [
      uiStore.rhsContextId,
      uiStore.rhsView,
      channelStore.currentChannelId,
      threadStore.parentPostId,
    ] as const,
  async ([newId, view]) => {
    if (newId && view === 'thread') {
      loading.value = true
      try {
        await threadStore.openThread(newId)
        // Mark thread as read when opened
        if (teamStore.currentTeamId) {
          try {
            await threadsApi.markAsRead(newId, teamStore.currentTeamId)
          } catch (e) {
            log.error('Failed to mark thread as read:', e)
          }
        }
      } catch (e) {
        log.error('Failed to fetch thread:', e)
      } finally {
        loading.value = false
      }
    }
  },
  { immediate: true }
)

function handlePosted(data: unknown) {
  const payload = (data && typeof data === 'object' ? data : {}) as { post?: Post }
  const raw = payload.post || (data as Post)
  if (raw) threadStore.onNewReply(raw)
}

onMounted(() => onEvent('posted', handlePosted))
onUnmounted(() => offEvent('posted', handlePosted))

async function sendReply() {
  if (!replyContent.value.trim() || !parentMessage.value) return
  await threadStore.sendReply(replyContent.value)
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    sendReply()
  }
}
</script>

<template>
  <ThreadListPanel v-if="!uiStore.rhsContextId" />
  <div v-else-if="parentMessage || loading || threadStore.error" class="flex-1 flex flex-col">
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

    <div
      v-if="threadStore.participants.length"
      data-testid="thread-participants"
      class="flex items-center gap-2 border-b border-border-dim px-4 py-2"
    >
      <span class="min-w-0 flex-1 truncate text-xs text-gray-600">
        {{ threadStore.participants.map(p => p.username || p.nickname || p.id).join(', ') }}
      </span>
      <button
        type="button"
        data-testid="thread-follow-toggle"
        class="min-h-11 shrink-0 rounded-lg border border-border-dim px-3 text-xs font-semibold"
        :class="threadStore.isFollowing ? 'bg-brand text-brand-foreground' : 'bg-surface'"
        :aria-pressed="threadStore.isFollowing"
        :disabled="threadStore.isUpdatingFollow"
        @click="threadStore.setFollow(!threadStore.isFollowing)"
      >
        {{ threadStore.isFollowing ? 'Following' : 'Follow' }}
      </button>
    </div>
    <p v-if="threadStore.error" role="alert" class="px-4 py-2 text-xs text-danger">
      {{ threadStore.error }}
    </p>

    <!-- Replies Count -->
    <div
      v-if="replies.length > 0"
      class="px-5 py-3 border-b border-border-dim text-[11px] font-bold text-gray-500 uppercase tracking-widest bg-surface/50"
    >
      {{ replies.length }} {{ replies.length === 1 ? 'reply' : 'replies' }}
    </div>

    <!-- Replies List -->
    <div class="flex-1 overflow-y-auto p-5 space-y-6 custom-scrollbar">
      <div v-if="loading" class="text-center py-10 text-gray-500">
        <div
          class="animate-spin w-6 h-6 border-2 border-primary border-t-transparent rounded-full mx-auto mb-3"
        ></div>
        <p class="text-xs font-medium uppercase tracking-wider">Loading replies...</p>
      </div>

      <div v-else-if="replies.length === 0" class="text-center py-12">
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
        </div>
      </div>
    </div>

    <!-- Reply Composer -->
    <div class="p-4 border-t border-border-dim bg-surface-dim/30">
      <p v-if="threadStore.replyError" role="alert" class="mb-2 text-xs text-danger">
        {{ threadStore.replyError }}
        <button type="button" class="min-h-9 underline" @click="sendReply">Retry</button>
      </p>
      <p v-if="threadStore.isSending" class="mb-1 text-xs text-gray-500">Sending...</p>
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
        <button
          type="button"
          aria-label="Send reply"
          :disabled="!replyContent.trim() || threadStore.isSending"
          class="mb-1 mr-1 rounded-lg bg-primary p-2.5 text-brand-foreground shadow-lg shadow-primary/20 transition-all hover:bg-brand-hover active:scale-95 disabled:cursor-not-allowed disabled:opacity-50"
          @click="sendReply"
        >
          <Send class="w-4 h-4" />
        </button>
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
