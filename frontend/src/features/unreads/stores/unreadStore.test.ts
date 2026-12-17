import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

const mocks = vi.hoisted(() => ({
  apiGet: vi.fn(),
  apiPost: vi.fn(),
  markAsRead: vi.fn(),
  markAsUnread: vi.fn(),
  setUnreadFromPost: vi.fn(),
}))

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('../../../api/client', () => ({
  default: { get: mocks.apiGet, post: mocks.apiPost },
}))
vi.mock('../../../api/channels', () => ({
  channelsApi: { markAsRead: mocks.markAsRead, markAsUnread: mocks.markAsUnread },
}))
vi.mock('../../../api/posts', () => ({
  postsApi: { setUnreadFromPost: mocks.setUnreadFromPost },
}))

import { useUnreadStore } from './unreadStore'

const CHANNEL_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
const TEAM_ID = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'
const UPPER_CHANNEL_ID = CHANNEL_ID.toUpperCase()
const UPPER_TEAM_ID = TEAM_ID.toUpperCase()

describe('useUnreadStore', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    mocks.markAsRead.mockResolvedValue({})
    mocks.apiPost.mockResolvedValue({})
  })

  it('applies snapshots atomically with normalized IDs, aliases and safe keys', () => {
    const store = useUnreadStore()
    store.channelUnreads = { stale: 9 }
    store.channelMentions = { stale: 9 }
    store.channelTeams = { stale: 'team-old' }
    store.teamUnreads = { 'team-old': 9 }

    store.applySnapshot(
      [
        { channel_id: UPPER_CHANNEL_ID, team_id: UPPER_TEAM_ID, unread_count: 3, mention_count: 2 },
        { channel_id: 'ch-msg', msg_count: 4 },
        { channel_id: 'ch-bad', unread_count: Number.NaN, msg_count: -2, mention_count: -1 },
        { channel_id: '__proto__', unread_count: 9 },
        { channel_id: 'constructor', unread_count: 9 },
        { channel_id: 'bad id', unread_count: 9 },
      ],
      [
        { team_id: UPPER_TEAM_ID, unread_count: 7 },
        { team_id: 'prototype', unread_count: 9 },
      ]
    )

    expect(store.channelUnreads).toEqual({ [CHANNEL_ID]: 3, 'ch-msg': 4, 'ch-bad': 0 })
    expect(store.channelMentions).toEqual({ [CHANNEL_ID]: 2, 'ch-msg': 0, 'ch-bad': 0 })
    expect(store.channelTeams).toEqual({ [CHANNEL_ID]: TEAM_ID })
    expect(store.teamUnreads).toEqual({ [TEAM_ID]: 7 })
    expect(Object.prototype).not.toHaveProperty('unread_count')
  })

  it('preserves mentions and team mappings when omitted, and clears mentions at zero unread', () => {
    const store = useUnreadStore()
    store.applySnapshot(
      [
        { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3, mention_count: 2 },
        { channel_id: 'ch-2', team_id: 'team-1', unread_count: 1, mention_count: 1 },
      ],
      [{ team_id: 'team-1', unread_count: 4 }]
    )

    store.applySnapshot([
      { channel_id: 'ch-1', unread_count: 2 },
      { channel_id: 'ch-2', unread_count: 0 },
      { channel_id: 'ch-3', unread_count: 5 },
    ])

    expect(store.channelUnreads).toEqual({ 'ch-1': 2, 'ch-2': 0, 'ch-3': 5 })
    expect(store.channelMentions).toEqual({ 'ch-1': 2, 'ch-2': 0, 'ch-3': 0 })
    expect(store.channelTeams).toEqual({ 'ch-1': 'team-1', 'ch-2': 'team-1' })
    expect(store.teamUnreads).toEqual({ 'team-1': 4 })
  })

  it('fetches overview through applySnapshot while preserving omitted mentions on unread channels', async () => {
    mocks.apiGet.mockResolvedValue({
      data: {
        channels: [
          { channel_id: 'ch-1', team_id: 'team-1', unread_count: 4 },
          { channel_id: 'ch-2', team_id: 'team-1', unread_count: 0 },
        ],
        teams: [{ team_id: 'team-1', unread_count: 4 }],
      },
    })
    const store = useUnreadStore()
    store.applySnapshot(
      [
        { channel_id: 'ch-1', team_id: 'team-1', unread_count: 2, mention_count: 3 },
        { channel_id: 'ch-2', team_id: 'team-1', unread_count: 1, mention_count: 2 },
      ],
      [{ team_id: 'team-1', unread_count: 3 }]
    )

    await store.fetchOverview()

    expect(mocks.apiGet).toHaveBeenCalledWith('/unreads/overview')
    expect(store.channelUnreads).toEqual({ 'ch-1': 4, 'ch-2': 0 })
    expect(store.channelMentions).toEqual({ 'ch-1': 3, 'ch-2': 0 })
    expect(store.teamUnreads).toEqual({ 'team-1': 4 })
  })

  it('updates unread updates with mention preservation, clearing and team deltas', () => {
    const store = useUnreadStore()
    store.applySnapshot(
      [
        { channel_id: 'ch-1', team_id: 'team-1', unread_count: 3, mention_count: 2 },
        { channel_id: 'ch-2', team_id: 'team-2', unread_count: 2 },
      ],
      [
        { team_id: 'team-1', unread_count: 3 },
        { team_id: 'team-2', unread_count: 2 },
      ]
    )

    store.handleUnreadUpdate({ channel_id: 'ch-1', unread_count: 5, mention_count: 4 })
    expect(store.channelUnreads['ch-1']).toBe(5)
    expect(store.channelMentions['ch-1']).toBe(4)
    expect(store.teamUnreads).toEqual({ 'team-1': 5, 'team-2': 2 })

    store.handleUnreadUpdate({ channel_id: 'ch-1', unread_count: 2 })
    expect(store.channelMentions['ch-1']).toBe(4)
    expect(store.teamUnreads['team-1']).toBe(2)

    store.handleUnreadUpdate({ channel_id: 'ch-1', unread_count: 0, mention_count: 9 })
    expect(store.channelMentions['ch-1']).toBe(0)
    expect(store.teamUnreads['team-1']).toBe(0)

    store.handleUnreadUpdate({ channel_id: 'ch-1', team_id: 'team-2', unread_count: 1 })
    expect(store.channelTeams['ch-1']).toBe('team-2')
    expect(store.teamUnreads).toEqual({ 'team-1': 0, 'team-2': 3 })
  })

  it('normalizes IDs for markAsRead, read state, setters, getters and clears', async () => {
    const store = useUnreadStore()
    store.applySnapshot(
      [{ channel_id: UPPER_CHANNEL_ID, team_id: UPPER_TEAM_ID, unread_count: 4, mention_count: 2 }],
      [{ team_id: UPPER_TEAM_ID, unread_count: 4 }]
    )

    expect(store.getChannelUnreadCount(UPPER_CHANNEL_ID)).toBe(4)
    expect(store.getTeamUnreadCount(UPPER_TEAM_ID)).toBe(4)
    expect(store.getChannelUnread(UPPER_CHANNEL_ID)).toBe(4)
    expect(store.getChannelMentions(UPPER_CHANNEL_ID)).toBe(2)
    expect(store.getTeamUnread(UPPER_TEAM_ID)).toBe(4)

    store.setReadState(UPPER_CHANNEL_ID, {
      last_read_message_id: 'post-1',
      first_unread_message_id: 'post-2',
    })
    expect(store.getChannelReadState(UPPER_CHANNEL_ID)).toEqual({
      last_read_message_id: 'post-1',
      first_unread_message_id: 'post-2',
    })
    expect(store.getChannelReadStateValue(UPPER_CHANNEL_ID)?.last_read_message_id).toBe('post-1')

    store.setChannelUnread(UPPER_CHANNEL_ID, 6)
    store.setChannelMentions(UPPER_CHANNEL_ID, 3)
    store.setTeamUnread(UPPER_TEAM_ID, 6)
    expect(store.channelUnreads[CHANNEL_ID]).toBe(6)
    expect(store.channelMentions[CHANNEL_ID]).toBe(3)
    expect(store.teamUnreads[TEAM_ID]).toBe(6)

    store.clearChannelUnread(UPPER_CHANNEL_ID)
    expect(store.channelUnreads[CHANNEL_ID]).toBe(0)
    expect(store.channelMentions[CHANNEL_ID]).toBe(0)
    expect(store.teamUnreads[TEAM_ID]).toBe(0)
    expect(store.channelReadStates[CHANNEL_ID]).toBeDefined()

    store.applySnapshot(
      [{ channel_id: UPPER_CHANNEL_ID, team_id: UPPER_TEAM_ID, unread_count: 4, mention_count: 2 }],
      [{ team_id: UPPER_TEAM_ID, unread_count: 4 }]
    )
    await store.markAsRead(UPPER_CHANNEL_ID)
    expect(mocks.markAsRead).toHaveBeenCalledWith(CHANNEL_ID, 'me')
    expect(store.channelUnreads[CHANNEL_ID]).toBe(0)
    expect(store.channelMentions[CHANNEL_ID]).toBe(0)
    expect(store.teamUnreads[TEAM_ID]).toBe(0)
    expect(store.channelReadStates[CHANNEL_ID]).toEqual({
      last_read_message_id: null,
      first_unread_message_id: null,
    })

    store.applySnapshot(
      [{ channel_id: UPPER_CHANNEL_ID, team_id: UPPER_TEAM_ID, unread_count: 2 }],
      [{ team_id: UPPER_TEAM_ID, unread_count: 2 }]
    )
    store.clearChannel(UPPER_CHANNEL_ID)
    expect(store.channelUnreads[CHANNEL_ID]).toBeUndefined()
    expect(store.channelMentions[CHANNEL_ID]).toBeUndefined()
    expect(store.channelTeams[CHANNEL_ID]).toBeUndefined()
    expect(store.channelReadStates[CHANNEL_ID]).toBeUndefined()
    expect(store.teamUnreads[TEAM_ID]).toBe(0)
  })

  it('bumps per-channel mention versions on every state mutation without resetting on clear', async () => {
    mocks.apiGet.mockResolvedValue({ data: { channels: [], teams: [] } })
    const store = useUnreadStore()
    const version = (id: string) => store.getMentionVersion(id)

    expect(version(CHANNEL_ID)).toBe(0)
    store.bumpMentionVersion(UPPER_CHANNEL_ID)
    expect(version(CHANNEL_ID)).toBe(1)
    store.bumpMentionVersion('__proto__')
    expect(version('__proto__')).toBe(0)

    store.applySnapshot([
      { channel_id: 'ch-old', unread_count: 1, mention_count: 1 },
      { channel_id: 'ch-new', unread_count: 1, mention_count: 1 },
    ])
    expect(version('ch-old')).toBe(1)
    expect(version('ch-new')).toBe(1)
    store.applySnapshot([{ channel_id: 'ch-new', unread_count: 2, mention_count: 1 }])
    expect(version('ch-old')).toBeGreaterThan(1)
    expect(version('ch-new')).toBeGreaterThan(1)

    let before = version('ch-new')
    store.clearChannelUnread('ch-new')
    expect(version('ch-new')).toBe(before + 1)

    before = version('ch-new')
    store.handleUnreadUpdate({ channel_id: 'ch-new', unread_count: 3, mention_count: 2 })
    expect(version('ch-new')).toBe(before + 1)

    before = version('ch-new')
    store.setChannelMentions('ch-new', 4)
    expect(version('ch-new')).toBe(before + 1)

    before = version('ch-new')
    store.setChannelUnread('ch-new', 5)
    expect(version('ch-new')).toBe(before + 1)

    before = version('ch-new')
    store.clearChannel('ch-new')
    expect(version('ch-new')).toBe(before + 1)

    store.applySnapshot([{ channel_id: 'ch-read', unread_count: 1, mention_count: 1 }])
    before = version('ch-read')
    await store.markAsRead('ch-read')
    expect(version('ch-read')).toBe(before + 1)

    before = version('ch-post')
    store.applyPostUnread({
      channel_id: 'ch-post',
      team_id: 'team-1',
      user_id: 'user-1',
      msg_count: 1,
      mention_count: 1,
      mention_count_root: 1,
      urgent_mention_count: 0,
      msg_count_root: 1,
      last_viewed_at: 0,
    })
    expect(version('ch-post')).toBe(before + 1)

    store.applySnapshot([{ channel_id: 'ch-clear', unread_count: 1, mention_count: 1 }])
    const staleVersion = version('ch-clear')
    expect(staleVersion).toBeGreaterThan(0)
    store.clearAllState()
    const afterClearAllState = version('ch-clear')
    expect(afterClearAllState).toBeGreaterThan(staleVersion)
    store.handleUnreadUpdate({ channel_id: 'ch-clear', unread_count: 1, mention_count: 1 })
    expect(version('ch-clear')).not.toBe(staleVersion)

    store.applySnapshot([{ channel_id: 'ch-clear', unread_count: 1, mention_count: 1 }])
    before = version('ch-clear')
    store.clearAll()
    expect(version('ch-clear')).toBeGreaterThan(before)
    expect(version('ch-clear')).toBeGreaterThan(0)

    store.applySnapshot([{ channel_id: 'ch-clear', unread_count: 1, mention_count: 1 }])
    before = version('ch-clear')
    await store.markAllAsRead()
    expect(version('ch-clear')).toBeGreaterThan(before)
    expect(version('ch-clear')).toBeGreaterThan(0)
  })

  it('bumps mention versions for post-unread and mark-as-unread paths', async () => {
    const store = useUnreadStore()
    const version = (id: string) => store.getMentionVersion(id)
    mocks.setUnreadFromPost.mockResolvedValue({
      data: {
        channel_id: 'ch-post',
        team_id: 'team-1',
        user_id: 'user-1',
        msg_count: 1,
        mention_count: 1,
        mention_count_root: 1,
        urgent_mention_count: 0,
        msg_count_root: 1,
        last_viewed_at: 0,
      },
    })
    const apiResolvers: Array<(value: unknown) => void> = []
    mocks.apiGet.mockImplementation(() => new Promise(resolve => apiResolvers.push(resolve)))

    await store.markAsUnreadFromPost('post-1')
    expect(mocks.setUnreadFromPost).toHaveBeenCalledWith('me', 'post-1', {
      collapsed_threads_supported: true,
    })
    expect(version('ch-post')).toBeGreaterThan(0)

    mocks.markAsUnread.mockResolvedValue({})
    const markPromise = store.markAsUnread('ch-mark')
    await vi.waitFor(() => expect(store.channelUnreads['ch-mark']).toBe(1))
    expect(version('ch-mark')).toBe(1)
    for (const resolve of apiResolvers) resolve({ data: { channels: [], teams: [] } })
    await markPromise
  })

  it('ignores malformed IDs and applies post unread updates with normalized IDs', async () => {
    mocks.apiGet.mockResolvedValue({
      data: {
        channels: [{ channel_id: UPPER_CHANNEL_ID, unread_count: 5 }],
        teams: [{ team_id: UPPER_TEAM_ID, unread_count: 5 }],
      },
    })
    const store = useUnreadStore()

    store.setChannelUnread('__proto__', 9)
    store.setChannelUnread('bad id', 9)
    store.setChannelMentions('constructor', 9)
    store.setTeamUnread('prototype', 9)
    store.setReadState('', { last_read_message_id: 1, first_unread_message_id: null })
    expect(store.channelUnreads).toEqual({})
    expect(store.channelMentions).toEqual({})
    expect(store.teamUnreads).toEqual({})
    expect(store.channelReadStates).toEqual({})
    expect(store.getChannelUnreadCount('__proto__')).toBe(0)

    await store.markAsRead('__proto__')
    expect(mocks.markAsRead).not.toHaveBeenCalled()

    store.applyPostUnread({
      team_id: UPPER_TEAM_ID,
      user_id: 'user-1',
      channel_id: UPPER_CHANNEL_ID,
      msg_count: 5,
      mention_count: 2,
      mention_count_root: 2,
      urgent_mention_count: 0,
      msg_count_root: 5,
      last_viewed_at: 0,
    })
    expect(mocks.apiGet).toHaveBeenCalledWith('/unreads/overview')
    await vi.waitFor(() => expect(store.channelUnreads[CHANNEL_ID]).toBe(5))
    expect(store.channelMentions[CHANNEL_ID]).toBe(2)
  })
})
