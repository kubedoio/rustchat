<script setup lang="ts">
import { ref } from 'vue'
import { X, Search, Hash, Clock, MessageSquare } from 'lucide-vue-next'
import { format } from 'date-fns'
import { useTeamSearch } from '../../composables/useTeamSearch'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useTeamStore } from '@/features/teams/stores/teamStore'

const props = defineProps<{
  show: boolean
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'navigate', channelId: string, postId: string): void
}>()

const channelStore = useChannelStore()
const teamStore = useTeamStore()
const activeTeamId = () => teamStore.currentTeamId || teamStore.currentTeam?.id || null
const recentSearches = ref<string[]>([])

const recent = (terms: string) =>
  (recentSearches.value = [terms, ...recentSearches.value.filter(s => s !== terms)].slice(0, 5))
const { query, activeTerms, results, loading, loadingMore, error, hasMore, loadMore, start } =
  useTeamSearch({ teamId: activeTeamId, onSearch: recent })

function handleResultClick(channelId: string, postId: string) {
  emit('navigate', channelId, postId)
  emit('close')
}

function handleRecentClick(search: string) {
  if (query.value.trim() === search) void start()
  else query.value = search
}

function handleClose() {
  query.value = ''
  error.value = ''
  emit('close')
}

function getChannelName(channelId: string): string {
  const channel = channelStore.channels.find(c => c.id === channelId)
  return channel?.display_name || channel?.name || 'Unknown'
}
</script>

<template>
  <Teleport to="body">
    <div v-if="show" class="fixed inset-0 z-50 flex items-start justify-center pt-[10vh]">
      <!-- Backdrop -->
      <div class="absolute inset-0 bg-black/50" @click="handleClose"></div>

      <!-- Search Modal -->
      <div class="relative bg-white rounded-xl shadow-2xl w-full max-w-2xl mx-4 overflow-hidden">
        <!-- Search Input -->
        <div class="flex items-center px-4 py-3 border-b border-gray-200">
          <Search class="w-5 h-5 text-gray-400 mr-3" />
          <input
            v-model="query"
            type="text"
            placeholder="Search messages in this team..."
            aria-label="Search messages in current team"
            class="flex-1 bg-transparent text-lg text-gray-900 placeholder-gray-400 focus:outline-none"
            autofocus
          />
          <div class="flex items-center space-x-2">
            <kbd class="hidden sm:block px-2 py-1 text-xs bg-gray-100 text-gray-500 rounded"
              >ESC</kbd
            >
            <button class="p-1 hover:bg-gray-100 rounded" @click="handleClose">
              <X class="w-5 h-5 text-gray-400" />
            </button>
          </div>
        </div>

        <!-- Results Area -->
        <div class="max-h-[60vh] overflow-y-auto">
          <!-- Loading -->
          <div v-if="loading" class="p-8 text-center text-gray-500">
            <div
              class="animate-spin w-8 h-8 border-2 border-primary border-t-transparent rounded-full mx-auto"
            ></div>
            <p class="mt-2">Searching...</p>
          </div>

          <!-- Error -->
          <div v-else-if="error && !results.length" class="p-8 text-red-500" role="alert">
            {{ error }}
          </div>

          <!-- Results -->
          <div v-else-if="results.length > 0" class="py-2">
            <div class="px-4 py-2 text-xs font-semibold text-gray-500 uppercase">
              Showing {{ results.length }} {{ results.length === 1 ? 'result' : 'results' }}
            </div>
            <div
              v-for="post in results"
              :key="post.id"
              data-testid="search-result"
              class="px-4 py-3 hover:bg-gray-50 cursor-pointer border-b border-gray-100 last:border-0"
              @click="handleResultClick(post.channel_id, post.id)"
            >
              <div class="flex items-center space-x-2 text-xs text-gray-500 mb-1">
                <Hash class="w-3 h-3" />
                <span>{{ getChannelName(post.channel_id) }}</span>
                <span>•</span>
                <Clock class="w-3 h-3" />
                <span>{{ format(new Date(post.created_at), 'MMM d, yyyy') }}</span>
              </div>
              <div class="text-sm text-gray-900 line-clamp-2">
                {{ post.message }}
              </div>
            </div>
          </div>

          <!-- No Results -->
          <div
            v-else-if="activeTerms && results.length === 0"
            class="p-8 text-center text-gray-500"
          >
            <MessageSquare class="w-12 h-12 mx-auto mb-3 opacity-50" />
            <p v-if="hasMore">No matches on loaded pages — Load more</p>
            <p v-else>No results found for "{{ activeTerms }}"</p>
          </div>

          <!-- Empty State / Recent Searches -->
          <div v-else class="p-4">
            <div v-if="recentSearches.length > 0">
              <div class="text-xs font-semibold text-gray-500 uppercase mb-2">Recent Searches</div>
              <div class="space-y-1">
                <button
                  v-for="search in recentSearches"
                  :key="search"
                  class="flex items-center w-full px-3 py-2 text-sm text-gray-700 hover:bg-gray-100 rounded-lg"
                  @click="handleRecentClick(search)"
                >
                  <Clock class="w-4 h-4 mr-2 text-gray-400" />
                  {{ search }}
                </button>
              </div>
            </div>
            <div v-else class="text-center text-gray-500 py-6">
              <Search class="w-12 h-12 mx-auto mb-3 opacity-50" />
              <p>Start typing to search messages</p>
            </div>
          </div>
        </div>

        <!-- Footer -->
        <div
          class="px-4 py-2 border-t border-gray-200 bg-gray-50 text-xs text-gray-500 flex items-center justify-between"
        >
          <span>Team-scoped search · {{ results.length }} loaded</span>
          <span v-if="error && results.length" role="alert" class="text-red-500">{{ error }}</span>
          <button v-if="hasMore" class="p-2 text-primary" @click="loadMore">
            {{ loadingMore ? 'Loading...' : 'Load more' }}
          </button>
          <span v-else-if="!loading && activeTerms && !error" role="status">End of results</span>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.line-clamp-2 {
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
</style>
