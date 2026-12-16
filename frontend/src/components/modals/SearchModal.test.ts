// @vitest-environment jsdom

import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TeamSearchPage, TeamSearchPost } from '../../api/search'
import { HttpError } from '../../api/http/errors'

const mocks = vi.hoisted(() => ({
  searchTeam: vi.fn(),
  teamStore: {
    currentTeamId: 'team-1' as string | null,
    currentTeam: null as { id: string } | null,
  },
  channelStore: {
    channels: [] as Array<{ id: string; display_name?: string; name?: string }>,
  },
}))

vi.mock('../../api/search', async importOriginal => {
  const actual = await importOriginal<typeof import('../../api/search')>()
  return { ...actual, searchApi: { searchTeam: mocks.searchTeam } }
})

vi.mock('@/features/teams/stores/teamStore', () => ({
  useTeamStore: () => mocks.teamStore,
}))

vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => mocks.channelStore,
}))

function searchPost(id: string, message = `message ${id}`): TeamSearchPost {
  return {
    id,
    channel_id: 'channel-1',
    user_id: 'user-1',
    message,
    created_at: '2026-01-01T00:00:00.000Z',
  }
}

function searchPage(posts: TeamSearchPost[], has_more: boolean, page = 0): TeamSearchPage {
  return { posts, page, per_page: 20, has_more }
}

async function waitForSearch() {
  await vi.advanceTimersByTimeAsync(300)
  await flushPromises()
}

type ModalWrapper = Awaited<ReturnType<typeof mountModal>>

function buttonByText(wrapper: ModalWrapper, text: string) {
  return wrapper.findAll('button').find(button => button.text().trim() === text)
}

async function mountModal() {
  const SearchModal = (await import('./SearchModal.vue')).default
  return mount(SearchModal, {
    props: { show: true },
    global: {
      stubs: { teleport: true },
    },
  })
}

const inputSelector = 'input[aria-label="Search messages in current team"]'

describe('SearchModal team-scoped v4 search', () => {
  let wrapper: ModalWrapper | null = null

  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    mocks.teamStore.currentTeamId = 'team-1'
    mocks.teamStore.currentTeam = null
    mocks.channelStore.channels = [{ id: 'channel-1', display_name: 'General' }]
  })

  afterEach(() => {
    wrapper?.unmount()
    wrapper = null
    vi.useRealTimers()
  })

  it('searches the current team and loads the next page until exhausted', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('p1'), searchPost('p2')], true))
      .mockResolvedValueOnce(searchPage([searchPost('p3')], false, 1))

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(mocks.searchTeam).toHaveBeenCalledWith('team-1', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('Showing 2 results')
    expect(wrapper.text()).toContain('Team-scoped search · 2 loaded')
    expect(wrapper.text()).toContain('message p1')
    expect(wrapper.text()).toContain('message p2')

    const loadMore = buttonByText(wrapper, 'Load more')
    expect(loadMore).toBeDefined()
    await loadMore!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('Showing 3 results')
    expect(wrapper.text()).toContain('Team-scoped search · 3 loaded')
    expect(wrapper.text()).toContain('message p3')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
    expect(buttonByText(wrapper, 'Load more')).toBeUndefined()
  })

  it('shows singular/loaded counts and replaces the stale footer copy', async () => {
    mocks.searchTeam.mockResolvedValueOnce(searchPage([searchPost('only')], false))

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(wrapper.text()).toContain('Showing 1 result')
    expect(wrapper.text()).not.toContain('Showing 1 results')
    expect(wrapper.text()).toContain('Team-scoped search · 1 loaded')
    expect(wrapper.text()).not.toContain('PostgreSQL full-text search')
  })

  it('resets to page 0 and replaces results when the terms change', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('old')], true))
      .mockResolvedValueOnce(searchPage([searchPost('new')], false))

    wrapper = await mountModal()
    const input = wrapper.find(inputSelector)
    await input.setValue('first')
    await waitForSearch()
    expect(wrapper.text()).toContain('message old')

    await input.setValue('second')
    await waitForSearch()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'second',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message new')
    expect(wrapper.text()).not.toContain('message old')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
  })

  it('does not show a false empty state during debounce', async () => {
    mocks.searchTeam.mockResolvedValueOnce(searchPage([], false))

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')

    expect(mocks.searchTeam).not.toHaveBeenCalled()
    expect(wrapper.text()).not.toContain('No results found')
    expect(wrapper.text()).not.toContain('No matches on loaded pages')

    await waitForSearch()

    expect(mocks.searchTeam).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('No results found for "needle"')
  })

  it('clears a pending debounce timer when clicking the current recent search', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('first')], false))
      .mockResolvedValueOnce(searchPage([searchPost('second')], false))

    wrapper = await mountModal()
    const input = wrapper.find(inputSelector)
    await input.setValue('needle')
    await waitForSearch()
    expect(mocks.searchTeam).toHaveBeenCalledTimes(1)

    await input.setValue('')
    await input.setValue('needle')
    expect(mocks.searchTeam).toHaveBeenCalledTimes(1)

    const recent = wrapper.findAll('button').find(button => button.text().trim() === 'needle')
    expect(recent).toBeDefined()
    await recent!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenCalledTimes(2)
    expect(wrapper.text()).toContain('message second')

    await vi.advanceTimersByTimeAsync(1000)
    expect(mocks.searchTeam).toHaveBeenCalledTimes(2)
  })

  it('shows load-more guidance when an empty page still has more', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([], true))
      .mockResolvedValueOnce(searchPage([searchPost('p1')], false, 1))

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(wrapper.text()).toContain('No matches on loaded pages — Load more')
    expect(wrapper.text()).not.toContain('No results found')

    const loadMore = buttonByText(wrapper, 'Load more')
    expect(loadMore).toBeDefined()
    await loadMore!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message p1')
    expect(wrapper.text()).toContain('Showing 1 result')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
  })

  it('keeps results and allows retrying after a load-more error', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('p1')], true))
      .mockRejectedValueOnce(new Error('HTTP 500 error'))
      .mockResolvedValueOnce(searchPage([searchPost('p2')], false, 1))

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('message p1')
    expect(wrapper.find('[role="alert"]').text()).toContain('HTTP 500 error')
    expect(buttonByText(wrapper, 'Load more')).toBeDefined()

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message p2')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
  })

  it('shows a membership error from the server', async () => {
    mocks.searchTeam.mockRejectedValueOnce(
      new HttpError(403, { error: { message: 'Forbidden: Not a team member' } })
    )

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(wrapper.findAll('[role="alert"]')).toHaveLength(1)
    expect(wrapper.find('[role="alert"]').text()).toContain('Not a team member')
    expect(wrapper.text()).not.toContain('No results found')
  })

  it('requires a current team instead of falling back to global search', async () => {
    mocks.teamStore.currentTeamId = null

    wrapper = await mountModal()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(mocks.searchTeam).not.toHaveBeenCalled()
    expect(wrapper.find('[role="alert"]').text()).toContain('Select a team to search')
  })
})
