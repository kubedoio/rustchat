<script setup lang="ts">
import { ref, watch } from 'vue'
import { threadsApi, type Thread, type ThreadParticipant } from '../../api/threads'
import { useTeamStore } from '@/features/teams/stores/teamStore'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useUIStore } from '../../features/ui/stores/uiStore'
import { getApiErrorMessage } from '../../core/errors/errorUtils'

const teamStore = useTeamStore()
const channelStore = useChannelStore()
const uiStore = useUIStore()
const threads = ref<Thread[]>([])
const loading = ref(false)
const error = ref<string | null>(null)

const name = (p: ThreadParticipant | string) =>
  typeof p === 'string' ? p : p.username || p.nickname || p.id

async function load(): Promise<void> {
  const teamId = teamStore.currentTeamId || channelStore.currentChannel?.team_id
  if (!teamId) return
  loading.value = true
  error.value = null
  try {
    threads.value = (await threadsApi.list(teamId, { page: 0, per_page: 50 })).data?.threads || []
  } catch (loadError) {
    error.value = getApiErrorMessage(loadError) || 'Failed to load threads'
  } finally {
    loading.value = false
  }
}

function openThread(thread: Thread): void {
  const channelId = thread.post?.channel_id
  if (channelId) channelStore.selectChannel(channelId)
  uiStore.openRhs('thread', thread.id)
}

watch(
  () => [teamStore.currentTeamId, channelStore.currentChannel?.team_id],
  () => void load(),
  { immediate: true }
)
</script>

<template>
  <div data-testid="thread-list-panel" class="flex-1 min-h-0 space-y-2 overflow-y-auto p-3">
    <p v-if="loading" class="py-8 text-center text-xs text-gray-500">Loading threads...</p>
    <p v-else-if="error" role="alert" class="py-6 text-center text-xs text-danger">{{ error }}</p>
    <p v-else-if="threads.length === 0" class="py-10 text-center text-xs">
      No followed threads yet.
    </p>
    <button
      v-for="thread in threads"
      v-else
      :key="thread.id"
      :data-thread-id="thread.id"
      class="min-h-11 w-full rounded-lg border border-border-dim p-3 text-left"
      @click="openThread(thread)"
    >
      <span class="line-clamp-2 block text-sm font-medium">{{
        thread.post?.message || 'Thread'
      }}</span>
      <span class="mt-1 block truncate text-xs">
        {{ thread.participants.map(name).join(', ') }} · {{ thread.reply_count }} replies
      </span>
    </button>
  </div>
</template>
