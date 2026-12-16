// @vitest-environment jsdom

import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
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

describe('SearchPanel channel context with team-scoped v4 search', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.teamStore.currentTeamId = 'team-1'
    mocks.searchTeam.mockReset()
  })

  it('uses team-scoped paged search and filters each page to the current channel', async () => {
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

    const SearchPanel = (await import('./SearchPanel.vue')).default
    const wrapper = mount(SearchPanel, { props: { channelId: 'channel-1' } })
    await wrapper.find('input[aria-label="Search messages in this channel"]').setValue('needle')
    await new Promise(resolve => setTimeout(resolve, 340))
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenCalledWith('team-1', {
      terms: 'needle',
      page: 0,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('in channel')
    expect(wrapper.text()).not.toContain('other channel')

    await wrapper.find('button[aria-label="Load more search results"]').trigger('click')
    await flushPromises()

    expect(mocks.searchTeam).toHaveBeenLastCalledWith('team-1', {
      terms: 'needle',
      page: 1,
      per_page: 20,
    })
    expect(wrapper.text()).toContain('second page')
    expect(wrapper.text()).not.toContain('other two')
    expect(wrapper.find('[role="status"]').text()).toBe('End of results')
    wrapper.unmount()
  })
})
