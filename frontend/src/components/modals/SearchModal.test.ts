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

function searchPage(posts: TeamSearchPost[], has_more: boolean, page: number = 0): TeamSearchPage {
  return { posts, page, per_page: 20, has_more }
}

const waitForDebounce = () => new Promise(resolve => setTimeout(resolve, 340))

async function mountModal() {
  const SearchModal = (await import('./SearchModal.vue')).default
  return mount(SearchModal, {
    props: { show: true },
    global: {
      stubs: { teleport: true },
    },
  })
}

describe('SearchModal team-scoped v4 search', () => {
  let wrapper: Awaited<ReturnType<typeof mountModal>> | null = null

  beforeEach(() => {
    vi.clearAllMocks()
    mocks.teamStore.currentTeamId = 'team-1'
    mocks.teamStore.currentTeam = null
    mocks.channelStore.channels = [{ id: 'channel-1', display_name: 'General' }]
  })

  afterEach(() => {
    wrapper?.unmount()
    wrapper = null
  })

  it('searches the current team and loads the next page until exhausted', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('p1'), searchPost('p2')], true))
      .mockResolvedValueOnce(searchPage([searchPost('p3')], false, 1))

    wrapper = await mountModal()
    const input = wrapper.find('input[aria-label="Search messages in current team"]')
    await input.setValue('needle')
    await waitForDebounce()
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenCalledWith('team-1', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message p1')
    expect(wrapper.text()).toContain('message p2')

    const loadMore = wrapper.find('button[aria-label="Load more search results"]')
    expect(loadMore.exists()).toBe(true)
    await loadMore.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message p3')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
    expect(wrapper.find('button[aria-label="Load more search results"]').exists()).toBe(false)
  })

  it('resets to page 0 and replaces results when the terms change', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('old')], true))
      .mockResolvedValueOnce(searchPage([searchPost('new')], false))

    wrapper = await mountModal()
    const input = wrapper.find('input[aria-label="Search messages in current team"]')
    await input.setValue('first')
    await waitForDebounce()
    await flushPromises()
    expect(wrapper.text()).toContain('message old')

    await input.setValue('second')
    await waitForDebounce()
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'second',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('message new')
    expect(wrapper.text()).not.toContain('message old')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
  })

  it('keeps results and allows retrying after a load-more error', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(searchPage([searchPost('p1')], true))
      .mockRejectedValueOnce(new Error('HTTP 500 error'))
      .mockResolvedValueOnce(searchPage([searchPost('p2')], false, 1))

    wrapper = await mountModal()
    await wrapper.find('input[aria-label="Search messages in current team"]').setValue('needle')
    await waitForDebounce()
    await flushPromises()

    await wrapper.find('button[aria-label="Load more search results"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('message p1')
    expect(wrapper.find('[role="alert"]').text()).toContain('HTTP 500 error')
    expect(wrapper.find('button[aria-label="Load more search results"]').exists()).toBe(true)

    await wrapper.find('button[aria-label="Load more search results"]').trigger('click')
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
    await wrapper.find('input[aria-label="Search messages in current team"]').setValue('needle')
    await waitForDebounce()
    await flushPromises()

    expect(wrapper.find('[role="alert"]').text()).toContain('Not a team member')
    expect(wrapper.text()).not.toContain('No results found')
  })

  it('requires a current team instead of falling back to global search', async () => {
    mocks.teamStore.currentTeamId = null

    wrapper = await mountModal()
    await wrapper.find('input[aria-label="Search messages in current team"]').setValue('needle')
    await waitForDebounce()
    await flushPromises()

    expect(mocks.searchTeam).not.toHaveBeenCalled()
    expect(wrapper.find('[role="alert"]').text()).toContain('Select a team to search')
  })
})
