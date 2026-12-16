import { onUnmounted, ref, watch } from 'vue'
import * as search from '../api/search'

export function useTeamSearch(options: {
  teamId: () => string | null
  minLength?: number
  onSearch?: (terms: string) => void
}) {
  const min = options.minLength ?? 2
  const query = ref('')
  const activeTerms = ref('')
  const results = ref<search.TeamSearchPost[]>([])
  const loading = ref(false)
  const loadingMore = ref(false)
  const error = ref('')
  const hasMore = ref(false)
  let page = 0
  let version = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  function reset() {
    activeTerms.value = error.value = ''
    results.value = []
    page = 0
    hasMore.value = loading.value = loadingMore.value = false
    return ++version
  }
  async function run(nextPage: number, append: boolean) {
    const teamId = options.teamId()
    if (!teamId) return (reset(), void (error.value = 'Select a team to search'))
    const current = append ? ++version : reset()
    if (append) loadingMore.value = true
    else void ((activeTerms.value = query.value.trim()), (loading.value = true))
    error.value = ''
    try {
      const response = await search.searchApi.searchTeam(teamId, {
        terms: activeTerms.value,
        page: nextPage,
        per_page: search.DEFAULT_SEARCH_PER_PAGE,
      })
      if (current !== version) return
      if (append) {
        const ids = new Set(results.value.map(post => post.id))
        results.value.push(...response.posts.filter(post => !ids.has(post.id)))
      } else void ((results.value = response.posts), options.onSearch?.(activeTerms.value))
      page = nextPage
      hasMore.value = response.has_more
    } catch (e) {
      if (current === version) error.value = search.getSearchErrorMessage(e)
    } finally {
      if (current === version) loading.value = loadingMore.value = false
    }
  }
  const stop = () => void (timer && clearTimeout(timer))
  const canSearch = () => query.value.trim().length >= min
  const start = () => void (stop(), canSearch() && run(0, false))
  const loadMore = () =>
    void (!loading.value && !loadingMore.value && hasMore.value && run(page + 1, true))
  const rewatch = () => (stop(), reset(), canSearch() && (timer = setTimeout(start, 300)))
  watch(query, rewatch)
  watch(options.teamId, rewatch)
  onUnmounted(() => void (stop(), version++))
  return { query, activeTerms, results, loading, loadingMore, error, hasMore, loadMore, start }
}
