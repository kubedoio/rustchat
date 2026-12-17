// Unread Store - Backwards-compatible state management for unread counts

import { log } from '@/utils/log'
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import api from '../../../api/client'
import { channelsApi } from '../../../api/channels'
import { postsApi, type ChannelUnreadAt } from '../../../api/posts'
import { normalizeEntityId } from '../../../utils/idCompat'

export interface ChannelUnread {
  channel_id: string
  team_id?: string
  unread_count?: number
  msg_count?: number
  mention_count?: number
}

export interface TeamUnread {
  team_id: string
  unread_count: number
}

export interface UnreadOverview {
  channels: ChannelUnread[]
  teams: TeamUnread[]
}

export interface ReadState {
  last_read_message_id: string | number | null
  first_unread_message_id: string | number | null
}

const UNSAFE_KEYS = new Set(['__proto__', 'constructor', 'prototype'])

export function normalizeUnreadId(value: unknown): string | undefined {
  const id = normalizeEntityId(value)
  return id && /^[a-zA-Z0-9_-]+$/.test(id) && !UNSAFE_KEYS.has(id) ? id : undefined
}

export function toFinite(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? Math.max(0, value) : undefined
}

const readCount = (m: Record<string, number>, id: string) => m[normalizeUnreadId(id) ?? ''] || 0
const readState = (m: Record<string, ReadState>, id: string) => m[normalizeUnreadId(id) ?? '']

export const useUnreadStore = defineStore('unreadStore', () => {
  // State (legacy shape using Records)
  const channelUnreads = ref<Record<string, number>>({})
  const teamUnreads = ref<Record<string, number>>({})
  const channelMentions = ref<Record<string, number>>({})
  const channelTeams = ref<Record<string, string>>({})
  const channelReadStates = ref<Record<string, ReadState>>({})

  const loading = ref(false)
  const mentionVersions = new Map<string, number>()
  const bumpMentionVersion = (channelId: string) => {
    const id = normalizeUnreadId(channelId)
    if (id) mentionVersions.set(id, (mentionVersions.get(id) ?? 0) + 1)
  }
  const getMentionVersion = (id: string) => mentionVersions.get(normalizeUnreadId(id) ?? '') ?? 0

  function clearAllState() {
    channelUnreads.value = {}
    teamUnreads.value = {}
    channelMentions.value = {}
    channelTeams.value = {}
    channelReadStates.value = {}
    mentionVersions.forEach((_, id) => bumpMentionVersion(id))
  }

  function adjustTeamUnread(teamId: unknown, delta: number) {
    const id = normalizeUnreadId(teamId)
    if (!id || !Number.isFinite(delta) || delta === 0) return
    teamUnreads.value[id] = Math.max(0, (teamUnreads.value[id] || 0) + delta)
  }

  function applySnapshot(channels: ReadonlyArray<unknown>, teams?: ReadonlyArray<unknown>) {
    const nextUnreads: Record<string, number> = {}
    const nextMentions: Record<string, number> = {}
    const nextTeams: Record<string, string> = {}
    for (const raw of Array.isArray(channels) ? channels : []) {
      if (!raw || typeof raw !== 'object') continue
      const c = raw as Record<string, unknown>
      const id = normalizeUnreadId(c.channel_id)
      if (!id) continue
      const unread = toFinite(c.unread_count) ?? toFinite(c.msg_count) ?? 0
      const mention = toFinite(c.mention_count)
      nextUnreads[id] = unread
      nextMentions[id] = mention ?? (unread === 0 ? 0 : (channelMentions.value[id] ?? 0))
      const teamId = normalizeUnreadId(c.team_id) ?? normalizeUnreadId(channelTeams.value[id])
      if (teamId) nextTeams[id] = teamId
    }
    for (const map of [channelUnreads.value, channelMentions.value, nextUnreads])
      for (const id of Object.keys(map)) bumpMentionVersion(id)
    channelUnreads.value = nextUnreads
    channelMentions.value = nextMentions
    channelTeams.value = nextTeams
    if (teams === undefined) return
    const nextTeamUnreads: Record<string, number> = {}
    for (const raw of Array.isArray(teams) ? teams : []) {
      if (!raw || typeof raw !== 'object') continue
      const t = raw as Record<string, unknown>
      const id = normalizeUnreadId(t.team_id)
      if (id) nextTeamUnreads[id] = toFinite(t.unread_count) ?? 0
    }
    teamUnreads.value = nextTeamUnreads
  }

  async function fetchOverview() {
    loading.value = true
    try {
      const response = await api.get<UnreadOverview>('/unreads/overview')
      const { channels, teams } = response.data

      // Reset and populate
      applySnapshot(channels, teams)
    } catch (error) {
      log.error('Failed to fetch unread overview:', error)
    } finally {
      loading.value = false
    }
  }

  function clearChannelUnread(channelId: string) {
    const id = normalizeUnreadId(channelId)
    if (!id) return
    adjustTeamUnread(channelTeams.value[id], -(channelUnreads.value[id] || 0))
    channelUnreads.value[id] = 0
    channelMentions.value[id] = 0
    bumpMentionVersion(id)
  }

  async function markAsRead(channelId: string, userId: string = 'me') {
    const id = normalizeUnreadId(channelId)
    if (!id) return
    try {
      await channelsApi.markAsRead(id, normalizeUnreadId(userId) ?? 'me')

      // Optimistic update
      clearChannelUnread(id)

      // Clear the "new messages" line state locally too
      if (channelReadStates.value[id]) {
        channelReadStates.value[id] = {
          last_read_message_id: null,
          first_unread_message_id: null,
        }
      }
    } catch (error) {
      log.error('Failed to mark channel as read:', error)
    }
  }

  async function markAsUnread(channelId: string, userId: string = 'me') {
    const id = normalizeUnreadId(channelId)
    if (!id) return
    try {
      await channelsApi.markAsUnread(id, normalizeUnreadId(userId) ?? 'me')

      // Optimistic update - set as having unread
      channelUnreads.value[id] = 1
      bumpMentionVersion(id)

      // Refresh overview to get accurate counts
      await fetchOverview()
    } catch (error) {
      log.error('Failed to mark channel as unread:', error)
    }
  }

  async function markAsUnreadFromPost(postId: string, userId: string = 'me') {
    const id = normalizeUnreadId(postId)
    if (!id) return
    try {
      const { data } = await postsApi.setUnreadFromPost(normalizeUnreadId(userId) ?? 'me', id, {
        collapsed_threads_supported: true,
      })
      applyPostUnread(data)
    } catch (error) {
      log.error('Failed to mark post as unread:', error)
      throw error
    }
  }

  async function markAllAsRead() {
    try {
      await api.post('/unreads/mark_all_read')
      channelUnreads.value = {}
      teamUnreads.value = {}
      channelMentions.value = {}
      channelTeams.value = {}
      mentionVersions.forEach((_, id) => bumpMentionVersion(id))
    } catch (error) {
      log.error('Failed to mark all as read:', error)
    }
  }

  function setReadState(channelId: string, state: ReadState) {
    const id = normalizeUnreadId(channelId)
    if (id) channelReadStates.value[id] = state
  }

  function handleUnreadUpdate(data: ChannelUnread) {
    const channelId = normalizeUnreadId(data.channel_id)
    if (!channelId) return
    const previous = channelUnreads.value[channelId] || 0
    const next = toFinite(data.unread_count) ?? 0
    channelUnreads.value[channelId] = next
    const previousTeam = normalizeUnreadId(channelTeams.value[channelId])
    const nextTeam = normalizeUnreadId(data.team_id) ?? previousTeam
    if (nextTeam) channelTeams.value[channelId] = nextTeam
    if (previousTeam && previousTeam !== nextTeam) adjustTeamUnread(previousTeam, -previous)
    adjustTeamUnread(nextTeam, previousTeam === nextTeam ? next - previous : next)
    const mention = next === 0 ? 0 : toFinite(data.mention_count)
    if (mention !== undefined) channelMentions.value[channelId] = mention
    bumpMentionVersion(channelId)
  }

  function applyPostUnread(data: ChannelUnreadAt) {
    const channelId = normalizeUnreadId(data.channel_id)
    if (channelId) channelMentions.value[channelId] = toFinite(data.mention_count) ?? 0
    if (channelId) bumpMentionVersion(channelId)
    // Mattermost post_unread/set_unread returns msg_count as read-position counter.
    // Keep unread counters authoritative from overview/unread events.
    void fetchOverview()
  }

  const totalUnreadCount = computed(() =>
    Object.values(channelUnreads.value).reduce((a, b) => a + b, 0)
  )
  const totalMentionCount = computed(() =>
    Object.values(channelMentions.value).reduce((a, b) => a + b, 0)
  )
  const getChannelUnreadCount = computed(() => (id: string) => readCount(channelUnreads.value, id))
  const getTeamUnreadCount = computed(() => (id: string) => readCount(teamUnreads.value, id))
  const getChannelReadState = computed(() => (id: string) => readState(channelReadStates.value, id))

  // Feature-compatible setters (using Record-based state)
  function getChannelUnread(channelId: string): number {
    return readCount(channelUnreads.value, channelId)
  }

  function getChannelMentions(channelId: string): number {
    return readCount(channelMentions.value, channelId)
  }

  function getTeamUnread(teamId: string): number {
    return readCount(teamUnreads.value, teamId)
  }

  function getChannelReadStateValue(channelId: string): ReadState | undefined {
    return readState(channelReadStates.value, channelId)
  }

  function setChannelUnread(channelId: string, count: number) {
    const id = normalizeUnreadId(channelId)
    if (id) channelUnreads.value[id] = count
    if (id) bumpMentionVersion(id)
  }

  function setChannelMentions(channelId: string, count: number) {
    const id = normalizeUnreadId(channelId)
    if (id) channelMentions.value[id] = count
    if (id) bumpMentionVersion(id)
  }

  function setTeamUnread(teamId: string, count: number) {
    const id = normalizeUnreadId(teamId)
    if (id) teamUnreads.value[id] = count
  }

  function clearChannel(channelId: string) {
    const id = normalizeUnreadId(channelId)
    if (!id) return
    adjustTeamUnread(channelTeams.value[id], -(channelUnreads.value[id] || 0))
    delete channelUnreads.value[id]
    delete channelMentions.value[id]
    delete channelTeams.value[id]
    delete channelReadStates.value[id]
    bumpMentionVersion(id)
  }

  function clearAll() {
    channelUnreads.value = {}
    channelMentions.value = {}
    teamUnreads.value = {}
    channelTeams.value = {}
    channelReadStates.value = {}
    mentionVersions.forEach((_, id) => bumpMentionVersion(id))
  }

  function setLoading(value: boolean) {
    loading.value = value
  }

  return {
    // State
    channelUnreads,
    teamUnreads,
    channelMentions,
    channelTeams,
    channelReadStates,
    loading,
    // Actions
    clearAllState,
    applySnapshot,
    fetchOverview,
    markAsRead,
    markAsUnread,
    markAsUnreadFromPost,
    markAllAsRead,
    setReadState,
    handleUnreadUpdate,
    applyPostUnread,
    clearChannelUnread,
    // Getters
    totalUnreadCount,
    totalMentionCount,
    getChannelUnreadCount,
    getTeamUnreadCount,
    getChannelReadState,
    // Feature-compatible setters
    getChannelUnread,
    getChannelMentions,
    getTeamUnread,
    getChannelReadStateValue,
    setChannelUnread,
    setChannelMentions,
    setTeamUnread,
    clearChannel,
    clearAll,
    bumpMentionVersion,
    getMentionVersion,
    setLoading,
  }
})
