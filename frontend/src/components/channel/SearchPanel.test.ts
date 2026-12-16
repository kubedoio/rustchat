// @vitest-environment jsdom

import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TeamSearchPage, TeamSearchPost } from '../../api/search'

const mocks = vi.hoisted(() => ({
  searchTeam: vi.fn(),
  teamStore: {
    currentTeamId: 'team-1' as string | null,
    currentTeam: null as { id: string } | null,
    members: [{ user_id: 'user-1', username: 'alice' }],
  },
  channelStore: {
    currentChannel: { id: 'channel-1', team_id: 'team-1' },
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

function post(id: string, channelId: string, message: string): TeamSearchPost {
  return {
    id,
    channel_id: channelId,
    user_id: 'user-1',
    message,
    created_at: '2026-01-01T00:00:00.000Z',
  }
}

function page(posts: TeamSearchPost[], has_more: boolean, pageNo = 0): TeamSearchPage {
  return { posts, page: pageNo, per_page: 20, has_more }
}

async function waitForSearch() {
  await vi.advanceTimersByTimeAsync(300)
  await flushPromises()
}

type PanelWrapper = Awaited<ReturnType<typeof mountPanel>>

function buttonByText(wrapper: PanelWrapper, text: string) {
  return wrapper.findAll('button').find(button => button.text().trim() === text)
}

async function mountPanel() {
  const SearchPanel = (await import('./SearchPanel.vue')).default
  return mount(SearchPanel, { props: { channelId: 'channel-1' } })
}

const inputSelector = 'input[aria-label="Search messages in this team"]'

describe('SearchPanel team-scoped v4 search', () => {
  let wrapper: PanelWrapper | null = null

  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    mocks.teamStore.currentTeamId = 'team-1'
  })

  afterEach(() => {
    wrapper?.unmount()
    wrapper = null
    vi.useRealTimers()
  })

  it('shows team-scoped results across channels and paginates', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(
        page(
          [post('p1', 'channel-1', 'in channel'), post('p2', 'channel-2', 'other channel')],
          true
        )
      )
      .mockResolvedValueOnce(
        page(
          [post('p3', 'channel-1', 'second page'), post('p4', 'channel-2', 'other two')],
          false,
          1
        )
      )

    wrapper = await mountPanel()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(mocks.searchTeam).toHaveBeenCalledWith('team-1', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('in channel')
    expect(wrapper.text()).toContain('other channel')
    expect(wrapper.text()).not.toContain('No results found')

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('second page')
    expect(wrapper.text()).toContain('other two')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
    expect(buttonByText(wrapper, 'Load more')).toBeUndefined()
  })

  it('shows load-more guidance when an empty page still has more', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(page([], true))
      .mockResolvedValueOnce(page([post('p1', 'channel-2', 'found later')], false, 1))

    wrapper = await mountPanel()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()

    expect(wrapper.text()).toContain('No matches on loaded pages — Load more')
    expect(wrapper.text()).not.toContain('No results found')

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('found later')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
  })

  it('keeps Load more available to retry after a load-more error', async () => {
    mocks.searchTeam
      .mockResolvedValueOnce(page([post('p1', 'channel-1', 'first result')], true))
      .mockRejectedValueOnce(new Error('HTTP 500 error'))
      .mockResolvedValueOnce(page([post('p2', 'channel-1', 'retry result')], false, 1))

    wrapper = await mountPanel()
    await wrapper.find(inputSelector).setValue('needle')
    await waitForSearch()
    expect(wrapper.text()).toContain('first result')

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('first result')
    expect(wrapper.find('[role="alert"]').text()).toContain('HTTP 500 error')
    expect(buttonByText(wrapper, 'Load more')).toBeDefined()

    await buttonByText(wrapper, 'Load more')!.trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('retry result')
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
    expect(buttonByText(wrapper, 'Load more')).toBeUndefined()
  })

  it('does not show a false empty state during debounce', async () => {
    mocks.searchTeam.mockResolvedValueOnce(page([], false))

    wrapper = await mountPanel()
    await wrapper.find(inputSelector).setValue('needle')

    expect(mocks.searchTeam).not.toHaveBeenCalled()
    expect(wrapper.text()).not.toContain('No results found')

    await waitForSearch()

    expect(wrapper.text()).toContain('No results found')
    expect(wrapper.text()).toContain('We couldn\'t find anything matching "needle"')
  })
})
