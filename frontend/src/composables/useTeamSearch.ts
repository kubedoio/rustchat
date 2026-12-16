import { computed, onUnmounted, ref, watch } from 'vue'
import {
  DEFAULT_SEARCH_PER_PAGE,
  getSearchErrorMessage,
  searchApi,
  type TeamSearchPost,
} from '../api/search'

export function useTeamSearch(options: {
  teamId: () => string | null
  scope?: () => unknown
  filter?: (post: TeamSearchPost) => boolean
  minLength?: number
  onSearch?: (terms: string) => void
}) {
  const min = options.minLength ?? 2
  const query = ref('')
  const activeTerms = ref('')
  const raw = ref<TeamSearchPost[]>([])
  const results = computed(() => (options.filter ? raw.value.filter(options.filter) : raw.value))
  const loading = ref(false)
  const loadingMore = ref(false)
  const error = ref('')
  const hasMore = ref(false)
  let page = 0
  let version = 0
  let timer: ReturnType<typeof setTimeout> | undefined

  function reset() {
    version++
    activeTerms.value = ''
    raw.value = []
    page = 0
    hasMore.value = false
    loading.value = loadingMore.value = false
    error.value = ''
  }

  async function run(nextPage: number, append: boolean) {
    const teamId = options.teamId()
    if (!teamId) {
      reset()
      error.value = 'Select a team to search'
      return
    }
    const current = ++version
    if (append) {
      loadingMore.value = true
    } else {
      activeTerms.value = query.value.trim()
      raw.value = []
      page = 0
      hasMore.value = false
      loading.value = true
    }
    error.value = ''
    try {
      const response = await searchApi.searchTeam(teamId, {
        terms: activeTerms.value,
        page: nextPage,
        per_page: DEFAULT_SEARCH_PER_PAGE,
      })
      if (current !== version) return
      if (append) {
        const ids = new Set(raw.value.map(post => post.id))
        raw.value = [...raw.value, ...response.posts.filter(post => !ids.has(post.id))]
      } else {
        raw.value = response.posts
        options.onSearch?.(activeTerms.value)
      }
      page = nextPage
      hasMore.value = response.has_more
    } catch (e: unknown) {
      if (current === version) error.value = getSearchErrorMessage(e)
    } finally {
      if (current === version) loading.value = loadingMore.value = false
    }
  }

  const start = () => {
    if (query.value.trim().length >= min) void run(0, false)
  }
  const loadMore = () => {
    if (!loading.value && !loadingMore.value && hasMore.value) void run(page + 1, true)
  }

  watch(query, value => {
    if (timer) clearTimeout(timer)
    reset()
    if (value.trim().length >= min) timer = setTimeout(start, 300)
  })

  watch(
    () => options.scope?.() ?? options.teamId(),
    () => {
      if (timer) clearTimeout(timer)
      reset()
      if (query.value.trim().length >= min) start()
    }
  )

  onUnmounted(() => {
    if (timer) clearTimeout(timer)
    version++
  })

  return { query, activeTerms, results, loading, loadingMore, error, hasMore, loadMore, start }
}
