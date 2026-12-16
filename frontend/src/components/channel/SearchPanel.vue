<script setup lang="ts">
import { Search, ExternalLink } from 'lucide-vue-next'
import { format } from 'date-fns'
import { useTeamSearch } from '../../composables/useTeamSearch'
import type { TeamSearchPost } from '../../api/search'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useTeamStore } from '@/features/teams/stores/teamStore'

const props = defineProps<{
  channelId: string
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'jump', messageId: string): void
}>()

const c = useChannelStore()
const t = useTeamStore()
const activeTeamId = () => t.currentTeamId || t.currentTeam?.id || c.currentChannel?.team_id || null
const search = useTeamSearch({ teamId: activeTeamId, minLength: 1 })
const { query, activeTerms, results, loading, loadingMore, error, hasMore, loadMore } = search
const searchQuery = query
const searchResults = results

function jumpToMessage(message: TeamSearchPost) {
  emit('jump', message.id)
}

function authorName(post: TeamSearchPost): string {
  const member = t.members.find(member => member.user_id === post.user_id)
  return member?.username || member?.display_name || 'Unknown'
}
</script>

<template>
  <div class="flex-1 flex flex-col min-h-0 bg-bg-surface-1">
    <!-- Search Input Area -->
    <div class="p-sp-4 border-b border-border-1 bg-bg-surface-2/30">
      <div class="relative group">
        <Search
          class="absolute left-sp-3 top-1/2 -translate-y-1/2 w-4 h-4 text-text-3 group-focus-within:text-brand transition-standard"
        />
        <input
          v-model="searchQuery"
          type="text"
          placeholder="Search messages..."
          class="w-full pl-sp-7 pr-4 py-2 bg-bg-surface-1 border border-border-1 rounded-r-2 text-sm focus-ring shadow-1 transition-standard"
          autofocus
          aria-label="Search messages in this team"
        />
      </div>
    </div>

    <!-- Results List -->
    <div class="flex-1 overflow-y-auto custom-scrollbar">
      <div v-if="loading" class="text-center py-12 text-gray-500">
        <div
          class="animate-spin w-6 h-6 border-2 border-primary border-t-transparent rounded-full mx-auto mb-3"
        ></div>
        <p class="text-xs font-medium uppercase tracking-widest">Searching...</p>
      </div>

      <div
        v-else-if="activeTerms && searchResults.length === 0"
        class="text-center py-12 text-gray-500 px-6"
      >
        <div
          class="w-16 h-16 bg-surface-dim rounded-full flex items-center justify-center mx-auto mb-4 border border-border-dim"
        >
          <Search class="w-8 h-8 text-gray-300" />
        </div>
        <p v-if="error" role="alert" class="text-[15px] font-semibold text-red-500">{{ error }}</p>
        <p v-else-if="hasMore" class="font-semibold">No matches on loaded pages — Load more</p>
        <p v-else class="text-[15px] font-semibold text-gray-700">No results found</p>
        <p v-if="!error && !hasMore" class="text-xs text-gray-500 mt-1">
          We couldn't find anything matching "{{ activeTerms }}"
        </p>
      </div>

      <div v-else-if="!activeTerms" class="text-center py-16 text-gray-400 px-6">
        <Search class="w-16 h-16 mx-auto mb-4 opacity-10" />
        <p class="text-sm font-medium">Search messages in this team</p>
      </div>

      <div v-else class="divide-y divide-border-1">
        <div
          v-for="post in searchResults"
          :key="post.id"
          class="px-sp-5 py-sp-5 hover:bg-bg-surface-2 transition-standard group relative cursor-pointer border-l-2 border-transparent hover:border-brand/50"
          @click="jumpToMessage(post)"
        >
          <div class="flex items-start justify-between mb-sp-1">
            <div class="flex items-center space-x-sp-2">
              <span
                class="font-semibold text-sm text-text-1 hover:text-brand transition-standard"
                >{{ authorName(post) }}</span
              >
              <span class="text-xs text-text-3 font-medium tracking-tight">{{
                format(new Date(post.created_at), 'MMM d, h:mm a')
              }}</span>
            </div>
            <div
              class="opacity-0 group-hover:opacity-100 transition-standard transform translate-x-1 group-hover:translate-x-0"
            >
              <button
                class="text-text-3 hover:text-brand p-1.5 rounded-r-1 hover:bg-brand/5 transition-standard"
                title="Jump to message"
              >
                <ExternalLink class="w-4 h-4" />
              </button>
            </div>
          </div>
          <div class="text-[14px] text-text-2 line-clamp-3 mt-1 leading-relaxed">
            {{ post.message }}
          </div>
        </div>
      </div>

      <div v-if="activeTerms && (searchResults.length || hasMore)" class="py-sp-4 text-center">
        <p v-if="error" role="alert" class="text-xs text-red-500">{{ error }}</p>
        <button v-if="hasMore" class="p-2 text-brand" @click="loadMore">
          {{ loadingMore ? 'Loading...' : 'Load more' }}
        </button>
        <p v-else-if="!error" role="status" class="text-xs text-text-3">End of results</p>
      </div>
    </div>
  </div>
</template>
