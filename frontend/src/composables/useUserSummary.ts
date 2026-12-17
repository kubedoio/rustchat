import { computed, ref, watchEffect } from 'vue'
import { type User, usersApi } from '../api/users'
import { usePresenceStore } from '../features/presence'
import { normalizePresenceStatus } from '../features/presence/presencePresentation'
import { parseStatusExpiryMs, scheduleStatusExpiry } from '../features/presence/statusExpiry'
import { useTeamStore } from '@/features/teams/stores/teamStore'

export interface UserSummary {
  id: string
  username: string
  displayName?: string
  email?: string
  nickname?: string
  firstName?: string
  lastName?: string
  position?: string
  avatarUrl?: string
  presence: 'online' | 'away' | 'dnd' | 'offline'
  statusText?: string
  statusEmoji?: string
  statusExpiresAt?: number
}

interface HydratedUserRecord {
  id: string
  username: string
  display_name?: string | null
  email?: string | null
  nickname?: string | null
  first_name?: string | null
  last_name?: string | null
  position?: string | null
  avatar_url?: string | null
  presence?: string | null
  status_text?: string | null
  status_emoji?: string | null
  status_expires_at?: string | number | null
  fully_hydrated?: boolean
}

interface LiveUserStatusUpdate {
  userId: string
  presence?: string | null
  statusText?: string | null
  statusEmoji?: string | null
  statusExpiresAt?: string | number | null
}

export interface UserCustomStatusFields {
  text: string | null
  emoji: string | null
  expiresAt: string | number | null
}

const EMPTY_CUSTOM_STATUS: UserCustomStatusFields = { text: null, emoji: null, expiresAt: null }
const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === 'object' && !Array.isArray(value)

export function parseV4UserCustomStatus(user: unknown): UserCustomStatusFields | null {
  try {
    const rawProps = isRecord(user) ? user.props : undefined
    const props = isRecord(rawProps) ? rawProps : JSON.parse(String(rawProps))
    if (!isRecord(props)) return null
    const raw = props.customStatus ?? props.custom_status
    if (raw === undefined || raw === null || raw === '') return { ...EMPTY_CUSTOM_STATUS }
    const status = isRecord(raw) ? raw : JSON.parse(String(raw))
    if (!isRecord(status)) return null
    const text = typeof status.text === 'string' && status.text ? status.text : null
    const emoji = typeof status.emoji === 'string' && status.emoji ? status.emoji : null
    if (!text && !emoji) return { ...EMPTY_CUSTOM_STATUS }
    const rawExpiry = status.expires_at ?? status.expiresAt
    const expiryMs = parseStatusExpiryMs(rawExpiry)
    const expiresAt = expiryMs && expiryMs > 0 ? (rawExpiry as string | number) : null
    if (expiresAt && (expiryMs ?? 0) <= Date.now()) return { ...EMPTY_CUSTOM_STATUS }
    return { text, emoji, expiresAt }
  } catch {
    return null
  }
}

function isSafeUserId(userId: unknown): userId is string {
  return (
    typeof userId === 'string' &&
    /^[a-zA-Z0-9-]+$/i.test(userId) &&
    userId !== '__proto__' &&
    userId !== 'constructor' &&
    userId !== 'prototype'
  )
}

const hydratedUsers = ref<Record<string, HydratedUserRecord>>({})
const pendingUsers = ref<Record<string, boolean>>({})
const userErrors = ref<Record<string, string | undefined>>({})
const expiryTimers = new Map<string, ReturnType<typeof setTimeout>>()

export function clearUserSummaryCache() {
  hydratedUsers.value = {}
  pendingUsers.value = {}
  userErrors.value = {}
  expiryTimers.forEach(timer => clearTimeout(timer))
  expiryTimers.clear()
}

export function getCachedCustomStatus(userId: string): UserCustomStatusFields | null {
  const hydrated = isSafeUserId(userId) ? hydratedUsers.value[userId] : null
  const text = hydrated?.status_text || null
  const emoji = hydrated?.status_emoji || null
  const expiresAt = hydrated?.status_expires_at ?? null
  const expiresMs = parseStatusExpiryMs(expiresAt)
  if (!hydrated || (!text && !emoji) || (expiresMs !== null && expiresMs <= Date.now())) return null
  return { text, emoji, expiresAt }
}

function clearExpiredCustomStatus(userId: string) {
  if (!isSafeUserId(userId)) {
    return
  }
  const existing = hydratedUsers.value[userId]
  if (!existing) {
    return
  }

  hydratedUsers.value = {
    ...hydratedUsers.value,
    [userId]: {
      ...existing,
      status_text: null,
      status_emoji: null,
      status_expires_at: null,
    },
  }
}

function scheduleExpiry(userId: string, expiresAt: unknown) {
  scheduleStatusExpiry(expiryTimers, userId, expiresAt, () => {
    clearExpiredCustomStatus(userId)
  })
}

function upsertHydratedUser(userId: string, partial: Partial<HydratedUserRecord>) {
  if (!isSafeUserId(userId)) {
    return
  }
  const existing = hydratedUsers.value[userId]
  const next: HydratedUserRecord = Object.assign({ id: userId, username: '' }, existing, partial)

  hydratedUsers.value = {
    ...hydratedUsers.value,
    [userId]: next,
  }

  scheduleExpiry(userId, next.status_expires_at)
}

function mergeUserSummary(
  userId: string,
  teamStore = useTeamStore(),
  presenceStore = usePresenceStore()
): UserSummary | null {
  if (!isSafeUserId(userId)) {
    return null
  }
  const teamMember = teamStore.members.find(member => member.user_id === userId)
  const hydrated = hydratedUsers.value[userId]
  const livePresence = presenceStore.getUserPresence(userId).value?.presence
  const presence = normalizePresenceStatus(
    livePresence || hydrated?.presence || teamMember?.presence
  )
  const statusExpiresAt = parseStatusExpiryMs(hydrated?.status_expires_at)
  const statusExpired = Boolean(statusExpiresAt && statusExpiresAt <= Date.now())

  if (!teamMember && !hydrated) {
    return null
  }

  return {
    id: userId,
    username: hydrated?.username || teamMember?.username || '',
    displayName: hydrated?.display_name || teamMember?.display_name || undefined,
    email: hydrated?.email || undefined,
    nickname: hydrated?.nickname || undefined,
    firstName: hydrated?.first_name || undefined,
    lastName: hydrated?.last_name || undefined,
    position: hydrated?.position || undefined,
    avatarUrl: hydrated?.avatar_url || teamMember?.avatar_url || undefined,
    presence,
    statusText: statusExpired ? undefined : hydrated?.status_text || undefined,
    statusEmoji: statusExpired ? undefined : hydrated?.status_emoji || undefined,
    statusExpiresAt: statusExpired || statusExpiresAt == null ? undefined : statusExpiresAt,
  }
}

async function ensureUserSummary(userId: string) {
  if (!isSafeUserId(userId)) {
    return
  }
  const existing = hydratedUsers.value[userId]
  if (pendingUsers.value[userId] || existing?.fully_hydrated) {
    return
  }

  pendingUsers.value = { ...pendingUsers.value, [userId]: true }

  try {
    const { data } = await usersApi.get(userId)
    upsertHydratedUser(userId, {
      id: data.id,
      username: data.username,
      display_name: data.display_name,
      email: data.email,
      nickname: data.nickname ?? null,
      first_name: data.first_name ?? null,
      last_name: data.last_name ?? null,
      position: data.position ?? null,
      avatar_url: data.avatar_url,
      presence: data.presence,
      status_text: data.status_text ?? null,
      status_emoji: data.status_emoji ?? null,
      status_expires_at: data.status_expires_at ?? null,
      fully_hydrated: true,
    })
    userErrors.value = { ...userErrors.value, [userId]: undefined }
  } catch (err: any) {
    userErrors.value = {
      ...userErrors.value,
      [userId]: err?.response?.data?.message || 'Failed to load user profile',
    }
  } finally {
    pendingUsers.value = { ...pendingUsers.value, [userId]: false }
  }
}

function markPendingUsers(userIds: string[], pending: boolean) {
  const next = { ...pendingUsers.value }
  userIds.forEach(userId => {
    if (isSafeUserId(userId)) {
      next[userId] = pending
    }
  })
  pendingUsers.value = next
}

function mapHydratedUser(user: User): HydratedUserRecord {
  return {
    id: user.id,
    username: user.username,
    display_name: user.display_name,
    email: user.email,
    nickname: user.nickname ?? null,
    first_name: user.first_name ?? null,
    last_name: user.last_name ?? null,
    position: user.position ?? null,
    avatar_url: user.avatar_url ?? null,
    presence: user.presence ?? null,
    status_text: user.status_text ?? null,
    status_emoji: user.status_emoji ?? null,
    status_expires_at: user.status_expires_at ?? null,
    fully_hydrated: true,
  }
}

function upsertUsers(users: HydratedUserRecord[]) {
  const nextErrors = { ...userErrors.value }
  users.forEach(user => {
    if (isSafeUserId(user.id)) {
      upsertHydratedUser(user.id, user)
      nextErrors[user.id] = undefined
    }
  })
  userErrors.value = nextErrors
}

export function getUserSummarySnapshot(userId: string) {
  if (!isSafeUserId(userId)) {
    return null
  }
  return mergeUserSummary(userId)
}

export function prefetchUserSummaries(userIds: string[]) {
  const uniqueIds = [...new Set(userIds.filter(isSafeUserId))]
  const missingIds = uniqueIds.filter(userId => {
    const existing = hydratedUsers.value[userId]
    return !pendingUsers.value[userId] && !existing?.fully_hydrated
  })

  if (missingIds.length === 0) {
    return
  }

  markPendingUsers(missingIds, true)

  void usersApi
    .getByIds(missingIds)
    .then(({ data }) => {
      const users = data.map(mapHydratedUser)
      upsertUsers(users)

      const returnedIds = new Set(users.map(user => user.id))
      missingIds.forEach(userId => {
        if (!returnedIds.has(userId)) {
          userErrors.value = {
            ...userErrors.value,
            [userId]: 'Failed to load user profile',
          }
        }
      })
    })
    .catch((err: any) => {
      const message = err?.response?.data?.message || 'Failed to load user profile'
      const nextErrors = { ...userErrors.value }
      missingIds.forEach(userId => {
        nextErrors[userId] = message
      })
      userErrors.value = nextErrors
    })
    .finally(() => {
      markPendingUsers(missingIds, false)
    })
}

export function applyUserStatusSnapshot(update: LiveUserStatusUpdate) {
  if (!isSafeUserId(update.userId)) {
    return
  }
  const partial: Partial<HydratedUserRecord> = {}

  if (update.presence !== undefined) {
    partial.presence = update.presence
  }
  if ('statusText' in update) {
    partial.status_text = update.statusText ?? null
  }
  if ('statusEmoji' in update) {
    partial.status_emoji = update.statusEmoji ?? null
  }
  if ('statusExpiresAt' in update) {
    partial.status_expires_at = update.statusExpiresAt ?? null
  }

  upsertHydratedUser(update.userId, partial)
}

export function useUserSummary(userIdSource: () => string | null | undefined) {
  const teamStore = useTeamStore()
  const presenceStore = usePresenceStore()

  const userSummary = computed(() => {
    const userId = userIdSource()
    if (!userId) {
      return null
    }
    return mergeUserSummary(userId, teamStore, presenceStore)
  })

  const isLoading = computed(() => {
    const userId = userIdSource()
    return !!(userId && isSafeUserId(userId) && pendingUsers.value[userId])
  })

  const error = computed(() => {
    const userId = userIdSource()
    return (userId && isSafeUserId(userId) && userErrors.value[userId]) || ''
  })

  watchEffect(() => {
    const userId = userIdSource()
    if (!userId) {
      return
    }
    void ensureUserSummary(userId)
  })

  return {
    userSummary,
    isLoading,
    error,
  }
}
