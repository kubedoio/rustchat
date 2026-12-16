// @vitest-environment jsdom

import { defineComponent, h, nextTick, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TeamSearchPage, TeamSearchPost } from '../api/search'
import { HttpError } from '../api/http/errors'
import { useTeamSearch } from './useTeamSearch'

const mocks = vi.hoisted(() => ({
  searchTeam: vi.fn(),
}))

vi.mock('../api/search', async importOriginal => {
  const actual = await importOriginal<typeof import('../api/search')>()
  return { ...actual, searchApi: { ...actual.searchApi, searchTeam: mocks.searchTeam } }
})

function post(id: string, message = `message ${id}`): TeamSearchPost {
  return {
    id,
    channel_id: 'channel-1',
    user_id: 'user-1',
    message,
    created_at: '2026-01-01T00:00:00.000Z',
  }
}

function page(posts: TeamSearchPost[], has_more: boolean, pageNo = 0): TeamSearchPage {
  return { posts, page: pageNo, per_page: 20, has_more }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function setupSearch(onSearch?: (terms: string) => void) {
  const teamId = ref<string | null>('team-1')
  let search!: ReturnType<typeof useTeamSearch>
  const wrapper = mount(
    defineComponent({
      setup() {
        search = useTeamSearch({
          teamId: () => teamId.value,
          onSearch,
        })
        return () => h('div')
      },
    })
  )
  wrappers.push(wrapper)
  return { search, teamId, wrapper }
}

const wrappers: Array<{ unmount: () => void }> = []

async function typeQuery(
  query: { value: string },
  value: string,
  options: { advance?: boolean } = {}
) {
  query.value = value
  await nextTick()
  if (options.advance !== false) {
    await vi.advanceTimersByTimeAsync(300)
    await flushPromises()
  }
}

describe('useTeamSearch', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
  })

  afterEach(() => {
    while (wrappers.length) wrappers.pop()?.unmount()
    vi.useRealTimers()
  })

  it('ignores stale out-of-order responses', async () => {
    const first = deferred<TeamSearchPage>()
    const second = deferred<TeamSearchPage>()
    mocks.searchTeam.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    const { search } = setupSearch()

    await typeQuery(search.query, 'first')
    expect(mocks.searchTeam).toHaveBeenCalledTimes(1)
    await typeQuery(search.query, 'second')
    expect(mocks.searchTeam).toHaveBeenCalledTimes(2)
    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'second',
      page: 0,
      per_page: 20,
    })

    second.resolve(page([post('new')], false))
    await flushPromises()
    first.resolve(page([post('old')], false))
    await flushPromises()

    expect(search.results.value.map(result => result.id)).toEqual(['new'])
    expect(search.activeTerms.value).toBe('second')
    expect(search.loading.value).toBe(false)
  })

  it('filters duplicate ids when appending the next page', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(page([post('p1'), post('p2')], true))
      .mockResolvedValueOnce(page([post('p2'), post('p3')], false, 1))
    const { search } = setupSearch()

    await typeQuery(search.query, 'needle')
    expect(search.results.value.map(result => result.id)).toEqual(['p1', 'p2'])
    expect(search.hasMore.value).toBe(true)

    search.loadMore()
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(search.results.value.map(result => result.id)).toEqual(['p1', 'p2', 'p3'])
    expect(search.hasMore.value).toBe(false)
    expect(search.loadingMore.value).toBe(false)

    search.loadMore()
    expect(mocks.searchTeam).toHaveBeenCalledTimes(2)
  })

  it('keeps an exact-full page and handles the following empty page as exhausted', async () => {
    const fullPage = Array.from({ length: 20 }, (_, index) => post(`p${index}`))
    mocks.searchTeam
      .mockResolvedValueOnce(page(fullPage, true))
      .mockResolvedValueOnce(page([], false, 1))
    const { search } = setupSearch()

    await typeQuery(search.query, 'needle')
    expect(search.results.value).toHaveLength(20)
    expect(search.hasMore.value).toBe(true)

    search.loadMore()
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(search.results.value).toHaveLength(20)
    expect(search.hasMore.value).toBe(false)
    expect(search.activeTerms.value).toBe('needle')
    expect(search.error.value).toBe('')
  })

  it('ignores the previous team response when the team changes in flight', async () => {
    const first = deferred<TeamSearchPage>()
    const second = deferred<TeamSearchPage>()
    mocks.searchTeam.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    const { search, teamId } = setupSearch()

    await typeQuery(search.query, 'needle')
    expect(mocks.searchTeam).toHaveBeenCalledTimes(1)

    teamId.value = 'team-2'
    await nextTick()
    expect(search.activeTerms.value).toBe('')
    expect(search.results.value).toEqual([])
    await vi.advanceTimersByTimeAsync(300)

    expect(mocks.searchTeam).toHaveBeenCalledTimes(2)
    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-2', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })

    second.resolve(page([post('team2')], false))
    await flushPromises()
    first.resolve(page([post('team1')], false))
    await flushPromises()

    expect(search.results.value.map(result => result.id)).toEqual(['team2'])
    expect(search.activeTerms.value).toBe('needle')
  })

  it('maps empty-body 401/404 and network errors to readable messages', async () => {
    const { search } = setupSearch()

    mocks.searchTeam.mockRejectedValueOnce(new HttpError(401, null))
    await typeQuery(search.query, 'first')
    expect(search.error.value).toBe('Your session has expired. Please sign in again.')
    expect(search.loading.value).toBe(false)
    expect(search.results.value).toEqual([])

    mocks.searchTeam.mockRejectedValueOnce(new HttpError(404, null))
    await typeQuery(search.query, 'second')
    expect(search.error.value).toBe('This team was not found')

    mocks.searchTeam.mockRejectedValueOnce(new HttpError(0, null, 'Network error'))
    await typeQuery(search.query, 'third')
    expect(search.error.value).toBe('Network error. Please check your connection and try again.')
    expect(search.loading.value).toBe(false)
  })
})
