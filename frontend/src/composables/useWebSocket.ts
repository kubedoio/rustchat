import { log } from '@/utils/log'
import { ref } from 'vue'
import { useAuthStore } from '../features/auth/stores/authStore'
import { useMessageStore } from '@/features/messages/stores/messageStore'
import { postToMessage } from '@/features/messages/stores/messageStore'
import type { Message } from '@/features/messages/stores/messageStore'
import { usePresenceStore } from '../features/presence'
import type { PresenceStatus } from '../core/entities/User'
import { normalizeUnreadId, toFinite, useUnreadStore } from '@/features/unreads/stores/unreadStore'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { notifyPerm, showDesktopNotification } from '@/features/notifications/notificationRuntime'
import { useActivityStore } from '@/features/activity/stores/activityStore'
import { transformActivity } from '@/features/activity/activityMapper'
import { useToast } from './useToast'
import { postsApi, type ChannelUnreadAt, type Post } from '../api/posts'
import { v4Api } from '../api/client'
import type { Channel } from '../api/channels'
import { normalizeEntityId, normalizeIdsDeep } from '../utils/idCompat'
import * as userSummary from './useUserSummary'
import {
  MAX_RECONNECT_ATTEMPTS,
  WS_DISCONNECTED_TIMEOUT,
  WS_FAILED_TIMEOUT,
  RECONNECT_DELAY_BASE_MS,
  RECONNECT_DELAY_MAX_MS,
} from '../constants'

// Type for WebSocket listener callbacks
type WsListener = (data: unknown) => void

// Server -> Client
export interface WsEnvelope {
  type: 'event' | 'response' | 'error' | 'ack'
  event: string
  seq?: number
  channel_id?: string
  broadcast?: {
    channel_id?: string
    team_id?: string
    user_id?: string
  }
  data: unknown
}

// Client -> Server
export interface ClientEnvelope {
  type: 'command'
  event: string
  data: unknown
  channel_id?: string
  client_msg_id?: string
  seq?: number
}

// Singleton state
const ws = ref<WebSocket | null>(null)
const connected = ref(false)
const reconnectAttempts = ref(0)
const maxReconnectAttempts = MAX_RECONNECT_ATTEMPTS
const subscriptions = ref<Set<string>>(new Set())
const listeners = ref<Record<string, Set<WsListener>>>({})
let actionSeq = 1
let reconnectTimer: ReturnType<typeof setTimeout> | null = null
let wsConnectionId: string | null = null
let wsLastSeq = 0

// Coalesce resync requests so a burst of `resync_required` frames (e.g. one per
// buffered event after a queue overflow) causes a single snapshot refresh.
const RESYNC_COALESCE_MS = 1000
let lastResyncRequestAt: number | null = null

// Connection state management
type ConnectionStatus = 'connected' | 'reconnecting' | 'disconnected' | 'failed' | 'offline'
const connectionStatus = ref<ConnectionStatus>('connected')
const disconnectedAt = ref<Date | null>(null)
const reconnectAttempt = ref(0)
const nextRetryIn = ref(0)
const connectionError = ref<string | null>(null)
const networkOnline = ref(typeof navigator === 'undefined' ? true : navigator.onLine !== false)

let netEventHandler: ((type: string) => void) | null = null
function onNetEvent(event: Event) {
  netEventHandler?.(event.type)
}
function toggleNetworkListeners(add: boolean) {
  if (typeof window === 'undefined') return
  const toggle = (t: EventTarget, e: string) =>
    add ? t.addEventListener(e, onNetEvent) : t.removeEventListener(e, onNetEvent)
  toggle(window, 'online')
  toggle(window, 'offline')
  if (typeof document !== 'undefined') toggle(document, 'visibilitychange')
}

// Constants
const STATE_TRANSITION_MS = {
  TO_DISCONNECTED: WS_DISCONNECTED_TIMEOUT,
  TO_FAILED: WS_FAILED_TIMEOUT,
}

// Countdown timer
let countdownTimer: ReturnType<typeof setInterval> | null = null
// Elapsed-time state machine: `connectionStatus` must move from reconnecting
// to disconnected/failed even when the browser never delivers another socket
// event. Without this timer the UI could stay on "Reconnecting..." forever.
let statusTimer: ReturnType<typeof setInterval> | null = null

// E2E-only switch used by src/e2e/testHelpers.ts. It never becomes true in a
// production build; when set it suppresses automatic reconnect, refetch/retry
// so a test can observe the disconnected/failed states deterministically. The
// elapsed-time status timer still runs while suspended.
const e2eReconnectSuspended = ref(false)

function startStatusTimer() {
  // Elapsed-time transitions apply in production as well: if no socket event
  // arrives while disconnected, the UI must still progress from reconnecting
  // to disconnected/failed.
  if (statusTimer) return
  statusTimer = setInterval(() => updateConnectionStatus(), 1000)
}

function stopStatusTimer() {
  if (statusTimer) {
    clearInterval(statusTimer)
    statusTimer = null
  }
}

function startCountdown() {
  stopCountdown()
  nextRetryIn.value =
    Math.min(
      RECONNECT_DELAY_BASE_MS * Math.pow(1.5, reconnectAttempt.value),
      RECONNECT_DELAY_MAX_MS
    ) / 1000

  countdownTimer = setInterval(() => {
    if (nextRetryIn.value > 0) {
      nextRetryIn.value--
    } else {
      stopCountdown()
    }
  }, 1000)
}

function stopCountdown() {
  if (countdownTimer) {
    clearInterval(countdownTimer)
    countdownTimer = null
  }
}

function updateConnectionStatus() {
  if (!networkOnline.value) {
    connectionStatus.value = 'offline'
    stopCountdown()
    stopStatusTimer()
    return
  }

  if (connected.value) {
    connectionStatus.value = 'connected'
    disconnectedAt.value = null
    connectionError.value = null
    stopCountdown()
    stopStatusTimer()
    return
  }

  if (!disconnectedAt.value) {
    connectionStatus.value = 'reconnecting'
    return
  }

  const disconnectedMs = Date.now() - disconnectedAt.value.getTime()

  if (
    disconnectedMs >= STATE_TRANSITION_MS.TO_FAILED ||
    reconnectAttempt.value >= MAX_RECONNECT_ATTEMPTS
  ) {
    connectionStatus.value = 'failed'
    stopCountdown()
    stopStatusTimer()
  } else if (disconnectedMs >= STATE_TRANSITION_MS.TO_DISCONNECTED) {
    connectionStatus.value = 'disconnected'
    startStatusTimer()
  } else {
    connectionStatus.value = 'reconnecting'
    startStatusTimer()
  }
}

function clearReconnectTimer() {
  if (reconnectTimer) {
    clearTimeout(reconnectTimer)
    reconnectTimer = null
  }
}

type TerminalAuthReason = 'expired' | 'revoked' | 'deactivated' | 'token_changed'

function classifyTerminalAuthClose(event: CloseEvent): TerminalAuthReason | null {
  const reason = (event.reason || '').toLowerCase()
  // Terminal auth rejections: close code wins over reason text; never reconnect.
  if (event.code === 4001) return 'revoked'
  if (event.code === 4002) return 'deactivated'
  if (event.code === 4003) return 'token_changed'
  if (reason.includes('account deactivated')) return 'deactivated'
  if (reason.includes('token version changed')) return 'token_changed'
  if (reason.includes('session revoked')) return 'revoked'
  if (reason.includes('token expired') || (event.code === 1008 && reason.includes('token'))) {
    return 'expired'
  }
  return null
}

function normalizeWsTimestamp(value: unknown, fallback: string): string {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return new Date(value).toISOString()
  }
  if (typeof value === 'string' && value.length > 0) {
    return value
  }
  return fallback
}

function extractWsPostPayload(data: unknown): Record<string, unknown> | null {
  if (!data || typeof data !== 'object') {
    return null
  }

  if ('post' in data) {
    const wrappedPost = (data as Record<string, unknown>).post
    if (typeof wrappedPost === 'string') {
      try {
        const parsed = JSON.parse(wrappedPost)
        return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null
      } catch {
        return null
      }
    }
    if (wrappedPost && typeof wrappedPost === 'object') {
      return wrappedPost as Record<string, unknown>
    }
    return null
  }

  return data as Record<string, unknown>
}

function normalizeWsPost(data: unknown, envelopeChannelId?: string): Post | null {
  const rawPost = extractWsPostPayload(data)
  if (!rawPost || typeof rawPost.id !== 'string') {
    return null
  }
  const normalizedRawPost = normalizeIdsDeep(rawPost) as Record<string, unknown>

  const fallbackTimestamp = new Date().toISOString()
  const createdAt = normalizeWsTimestamp(
    normalizedRawPost.created_at ?? normalizedRawPost.create_at,
    fallbackTimestamp
  )
  const updatedAt = normalizeWsTimestamp(
    normalizedRawPost.updated_at ?? normalizedRawPost.update_at,
    createdAt
  )
  const postId = normalizeEntityId(normalizedRawPost.id) ?? (normalizedRawPost.id as string)
  const channelId =
    normalizeEntityId(normalizedRawPost.channel_id) ??
    normalizeEntityId(envelopeChannelId) ??
    (normalizedRawPost.channel_id as string | undefined) ??
    envelopeChannelId
  const userId =
    normalizeEntityId(normalizedRawPost.user_id) ??
    (normalizedRawPost.user_id as string | undefined)
  const rootPostId =
    normalizeEntityId(normalizedRawPost.root_post_id ?? normalizedRawPost.root_id) ??
    (normalizedRawPost.root_post_id as string | undefined) ??
    (normalizedRawPost.root_id as string | undefined)

  return {
    ...normalizedRawPost,
    id: postId,
    channel_id: channelId,
    user_id: userId,
    message: typeof normalizedRawPost.message === 'string' ? normalizedRawPost.message : '',
    root_post_id: rootPostId,
    root_id: rootPostId,
    created_at: createdAt,
    updated_at: updatedAt,
    client_msg_id: (normalizedRawPost.client_msg_id ?? normalizedRawPost.pending_post_id) as
      string | undefined,
    file_ids: Array.isArray(normalizedRawPost.file_ids)
      ? normalizedRawPost.file_ids.map((id: unknown) => normalizeEntityId(id) ?? id)
      : [],
    is_pinned:
      typeof normalizedRawPost.is_pinned === 'boolean' ? normalizedRawPost.is_pinned : false,
    seq: (normalizedRawPost.seq as number | undefined) ?? 0,
  } as unknown as Post
}

function normalizeWsEnvelope(envelope: WsEnvelope): WsEnvelope {
  const broadcastChannelId =
    normalizeEntityId(envelope.broadcast?.channel_id) ?? envelope.broadcast?.channel_id
  const channelId =
    normalizeEntityId(envelope.channel_id) ?? envelope.channel_id ?? broadcastChannelId

  return {
    ...envelope,
    channel_id: channelId,
    data: normalizeIdsDeep(envelope.data),
    broadcast: envelope.broadcast
      ? {
          ...envelope.broadcast,
          channel_id: broadcastChannelId,
          team_id: normalizeEntityId(envelope.broadcast.team_id) ?? envelope.broadcast.team_id,
          user_id: normalizeEntityId(envelope.broadcast.user_id) ?? envelope.broadcast.user_id,
        }
      : envelope.broadcast,
  }
}

function normalizeWsReactionPayload(data: unknown): Record<string, unknown> | null {
  if (!data || typeof data !== 'object') {
    return null
  }

  let rawReaction: unknown = data
  if ('reaction' in data) {
    rawReaction = (data as Record<string, unknown>).reaction
  }

  if (typeof rawReaction === 'string') {
    try {
      rawReaction = JSON.parse(rawReaction)
    } catch {
      return null
    }
  }

  if (!rawReaction || typeof rawReaction !== 'object') {
    return null
  }

  const normalized = normalizeIdsDeep(rawReaction) as Record<string, unknown>
  const emojiName =
    typeof normalized.emoji_name === 'string'
      ? normalized.emoji_name
      : typeof normalized.emoji === 'string'
        ? normalized.emoji
        : undefined

  if (!emojiName) {
    return null
  }

  return {
    ...normalized,
    post_id: normalizeEntityId(normalized.post_id) ?? normalized.post_id,
    user_id: normalizeEntityId(normalized.user_id) ?? normalized.user_id,
    emoji_name: emojiName,
  }
}

const asWsRecord = (v: unknown) =>
  v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null
function normalizeWsChannelType(value: unknown): Channel['channel_type'] {
  const raw = String(value || '').toLowerCase()
  if (raw === 'o' || raw === 'public') return 'public'
  if (raw === 'p' || raw === 'private') return 'private'
  if (raw === 'd' || raw === 'direct') return 'direct'
  if (raw === 'g' || raw === 'group') return 'group'
  return 'public'
}

function normalizeWsChannelPayload(data: unknown): Channel | null {
  if (!data || typeof data !== 'object') {
    return null
  }

  const dataObj = data as Record<string, unknown>
  const id = normalizeEntityId(dataObj.id) ?? (dataObj.id as string | undefined)
  const type = normalizeWsChannelType(dataObj.channel_type ?? dataObj.type)
  const rawTeam = dataObj.team_id
  const teamId = normalizeEntityId(rawTeam) ?? (rawTeam as string | null | undefined)
  const emptyTeamOk = (rawTeam == null || rawTeam === '') && /^(direct|group)$/.test(type)
  if (typeof id !== 'string' || !id || (!emptyTeamOk && (typeof teamId !== 'string' || !teamId))) {
    return null
  }

  const displayName =
    typeof dataObj.display_name === 'string' && dataObj.display_name
      ? dataObj.display_name
      : typeof dataObj.name === 'string'
        ? dataObj.name
        : ''
  const createdAtRaw = dataObj.created_at ?? dataObj.create_at

  return {
    id,
    team_id: teamId || '',
    name: typeof dataObj.name === 'string' ? dataObj.name : '',
    display_name: displayName,
    channel_type: type,
    header: typeof dataObj.header === 'string' ? dataObj.header : '',
    purpose: typeof dataObj.purpose === 'string' ? dataObj.purpose : '',
    created_at: normalizeWsTimestamp(createdAtRaw, new Date().toISOString()),
    creator_id:
      normalizeEntityId(dataObj.creator_id) ?? (dataObj.creator_id as string | undefined) ?? '',
    unreadCount: typeof dataObj.unreadCount === 'number' ? dataObj.unreadCount : 0,
    mentionCount: typeof dataObj.mentionCount === 'number' ? dataObj.mentionCount : 0,
  }
}

function normalizeWsPresence(value: unknown): PresenceStatus {
  const raw = String(value || '').toLowerCase()
  if (raw === 'online' || raw === 'away' || raw === 'dnd' || raw === 'offline') {
    return raw
  }
  return 'offline'
}

function parseWsChannelUpdated(data: unknown): Channel | null {
  try {
    const payload = asWsRecord(typeof data === 'string' ? JSON.parse(data) : data)
    const raw = payload && ('channel' in payload ? payload.channel : payload)
    return normalizeWsChannelPayload(typeof raw === 'string' ? JSON.parse(raw) : raw)
  } catch {
    return null
  }
}
function parseWsCustomStatusEvent(data: RawStatusData) {
  const text = typeof data.text === 'string' && data.text ? data.text : null
  const emoji = typeof data.emoji === 'string' && data.emoji ? data.emoji : null
  const expiry = data.expires_at
  const expiresAt = typeof expiry === 'string' || typeof expiry === 'number' ? expiry : null
  return text || emoji ? { text, emoji, expiresAt } : null
}
function parseWsPresenceEntry(raw: unknown) {
  const data = asWsRecord(raw)
  const userId = normalizeUnreadId(data?.user_id)
  const status = typeof data?.status === 'string' ? data.status.toLowerCase() : ''
  if (!data || !userId || !/^(online|away|dnd|offline)$/.test(status)) return null
  return { data, userId, status: normalizeWsPresence(status) }
}
const resolveWsChannelId = (data: Record<string, unknown> | null, envelope: WsEnvelope) =>
  normalizeUnreadId(data?.channel_id ?? envelope.channel_id ?? envelope.broadcast?.channel_id)
function logWsLookupFailure(label: string, id: string, error: unknown) {
  const status = (error as { status?: number } | null)?.status
  return status === 403 || status === 404 ? log.debug(label, id) : log.warn(label, id, error)
}
type WsCustomStatus = NonNullable<ReturnType<typeof parseWsCustomStatusEvent>>
/**
 * Validate an `activity_created` payload. The backend normally sends the full
 * snake_case ActivityResponse; it may also send a minimal fallback when the
 * joined lookup fails, which cannot be rendered and is ignored.
 */
function normalizeWsActivityPayload(data: unknown): Record<string, unknown> | null {
  if (!data || typeof data !== 'object') {
    return null
  }

  const dataObj = data as Record<string, unknown>
  const candidate =
    dataObj.activity && typeof dataObj.activity === 'object'
      ? (dataObj.activity as Record<string, unknown>)
      : dataObj

  if (
    typeof candidate.id !== 'string' ||
    !candidate.id ||
    typeof candidate.type !== 'string' ||
    !candidate.type ||
    typeof candidate.created_at !== 'string' ||
    !candidate.created_at
  ) {
    return null
  }

  return candidate
}

/**
 * Accept the shapes emitted for `activity_read`:
 * `{ activity_ids: [...] }`, a single `{ activity_id }` / `{ id }`, or `{ ids }`.
 */
function extractActivityReadIds(data: Record<string, unknown>): string[] {
  const candidates = [data.activity_ids, data.activityIds, data.ids, data.activity_id, data.id]
  const ids = new Set<string>()

  for (const candidate of candidates) {
    if (Array.isArray(candidate)) {
      for (const value of candidate) {
        if (typeof value === 'string' && value) {
          ids.add(value)
        }
      }
    } else if (typeof candidate === 'string' && candidate) {
      ids.add(candidate)
    }
  }

  return [...ids]
}

// Raw status data from WebSocket
interface RawStatusData {
  user_id?: unknown
  status?: unknown
  text?: unknown
  emoji?: unknown
  expires_at?: unknown
}

// Raw unread data from WebSocket
interface RawUnreadData {
  channel_id?: unknown
  msg_count?: unknown
  unread_count?: unknown
  mention_count?: unknown
}

export function useWebSocket() {
  const authStore = useAuthStore()
  const messageStore = useMessageStore()
  const presenceStore = usePresenceStore()
  const unreadStore = useUnreadStore()
  const channelStore = useChannelStore()
  const activityStore = useActivityStore()
  const toast = useToast()
  const refreshes = new Map<string, Promise<void>>()
  const hydrations = new Map<string, Promise<void>>()
  const statusLoads = new Map<string, Promise<void>>()
  const statusGens = new Map<string, number>()
  const followUps = new Set<string>()
  const isSelf = (id: string) => normalizeUnreadId(authStore.user?.id) === id
  const resetLoads = () =>
    [refreshes, hydrations, statusLoads, statusGens, followUps].forEach(m => m.clear())
  function applyFields(id: string, f: WsCustomStatus, status?: PresenceStatus) {
    userSummary.applyUserStatusSnapshot({
      userId: id,
      ...(status ? { presence: status } : {}),
      statusText: f.text,
      statusEmoji: f.emoji,
      statusExpiresAt: f.expiresAt,
    })
    if (isSelf(id)) authStore.syncUserStatusSnapshot({ ...(status ? { status } : {}), ...f })
  }
  function reconcileCustomStatus(userId: string): Promise<void> {
    const gen = statusGens.get(userId) ?? 0
    if (statusLoads.has(userId)) {
      followUps.add(userId)
      return statusLoads.get(userId)!
    }
    const promise = (async () => v4Api.get<unknown>(`/users/${userId}`))()
      .then(({ data }): void => {
        if (statusLoads.get(userId) !== promise || statusGens.get(userId) !== gen) return
        const parsed = userSummary.parseV4UserCustomStatus?.(data)
        if (parsed) applyFields(userId, parsed)
        else log.warn('Ignoring malformed custom status reconcile', userId)
      })
      .catch(error => logWsLookupFailure('Custom status reconcile skipped', userId, error))
      .finally(() => {
        if (statusLoads.get(userId) !== promise) return
        statusLoads.delete(userId)
        if (followUps.delete(userId) && userSummary.getCachedCustomStatus?.(userId))
          void reconcileCustomStatus(userId)
        else statusGens.delete(userId)
      })
    statusLoads.set(userId, promise)
    return promise
  }
  function handleStatusEntry(raw: unknown) {
    const entry = parseWsPresenceEntry(raw)
    if (!entry) return
    const { data, userId, status } = entry
    statusGens.set(userId, (statusGens.get(userId) ?? 0) + 1)
    presenceStore.updatePresenceFromEvent(userId, status)
    const fields = parseWsCustomStatusEvent(data)
    if (fields) {
      void [statusLoads, statusGens, followUps].forEach(m => m.delete(userId))
      return applyFields(userId, fields, status)
    }
    userSummary.applyUserStatusSnapshot({ userId, presence: status })
    if (isSelf(userId)) authStore.syncUserStatusSnapshot({ status })
    if (userSummary.getCachedCustomStatus?.(userId)) void reconcileCustomStatus(userId)
    else statusGens.delete(userId)
  }
  function upsertChannel(channel: Channel) {
    const existing = channelStore.channels.find(c => c.id === channel.id)
    if (!existing) return channelStore.addChannel(channel)
    const { unreadCount = channel.unreadCount, mentionCount = channel.mentionCount } = existing
    channelStore.updateChannel({ ...channel, unreadCount, mentionCount })
  }
  function hydrateChannel(channelId: string): Promise<void> {
    if (hydrations.has(channelId)) return hydrations.get(channelId)!
    const load = (url: string) =>
      v4Api.get<unknown>(url).catch(error => {
        logWsLookupFailure('Channel hydration skipped', channelId, error)
        return null
      })
    const lookup: { promise?: Promise<void> } = {}
    const active = () => hydrations.get(channelId) === lookup.promise
    const hydration = (async () => {
      const [channelRes, memberRes] = await Promise.all(
        [`/channels/${channelId}`, `/channels/${channelId}/members/me`].map(load)
      )
      if (!active()) return
      if (normalizeUnreadId(asWsRecord(memberRes?.data)?.channel_id) !== channelId) {
        if (memberRes) log.warn('Ignoring invalid channel membership payload', channelId)
        return
      }
      const channel = normalizeWsChannelPayload(channelRes?.data)
      if (channel) upsertChannel(channel)
      else if (channelRes) log.warn('Ignoring malformed channel payload', channelId)
    })().finally(() => active() && hydrations.delete(channelId))
    lookup.promise = hydration
    hydrations.set(channelId, hydration)
    return hydration
  }
  function refreshChannelMentions(channelId: string): Promise<void> {
    if (refreshes.has(channelId)) return refreshes.get(channelId)!
    const version = unreadStore.getMentionVersion(channelId)
    const refresh = v4Api
      .get<Record<string, unknown>>(`/channels/${channelId}/unread`)
      .then(({ data }) => {
        const mention = toFinite(data?.mention_count)
        if (refreshes.get(channelId) !== refresh) return
        if (mention === undefined || unreadStore.getMentionVersion(channelId) !== version) return
        if ((unreadStore.channelUnreads[channelId] || 0) <= 0) return
        unreadStore.setChannelMentions(channelId, mention)
      })
      .catch(error => log.warn('Failed to refresh channel mention count', channelId, error))
      .finally(() => refreshes.get(channelId) === refresh && refreshes.delete(channelId))
    refreshes.set(channelId, refresh)
    return refresh
  }

  const refetchCurrent = () => {
    const channelId = channelStore.currentChannelId
    if (channelId) void messageStore.fetchMessages(channelId)
  }
  const clientOffline = () => messageStore.isClientOffline?.() ?? !networkOnline.value
  const syncOnline = () => {
    networkOnline.value = typeof navigator === 'undefined' ? true : navigator.onLine !== false
    messageStore.setNetworkOffline?.(!networkOnline.value)
    return networkOnline.value
  }
  const retryPending = () => void messageStore.retryPendingMessages?.()
  const reconnectNow = () => {
    if (e2eReconnectSuspended.value) return
    const state = ws.value?.readyState
    if (state !== WebSocket.CONNECTING && state !== WebSocket.OPEN) {
      clearReconnectTimer()
      connect()
    }
  }
  netEventHandler = type => {
    if (type === 'offline') {
      networkOnline.value = false
      messageStore.setNetworkOffline?.(true)
      clearReconnectTimer()
      stopCountdown()
      updateConnectionStatus()
      return
    }
    if (type === 'visibilitychange') {
      if (typeof document === 'undefined' || document.visibilityState !== 'visible') return
      if (e2eReconnectSuspended.value) return
      if (!syncOnline()) return updateConnectionStatus()
      if (clientOffline() || !authStore.token) return
      if (connected.value) refetchCurrent()
      else reconnectNow()
      retryPending()
      return
    }
    networkOnline.value = true
    messageStore.setNetworkOffline?.(false)
    if (connected.value) updateConnectionStatus()
    else {
      connectionStatus.value = 'reconnecting'
      stopCountdown()
    }
    if (!authStore.token) return updateConnectionStatus()
    if (e2eReconnectSuspended.value) return
    if (connected.value) refetchCurrent()
    else reconnectNow()
    retryPending()
  }

  function applyInitialLoadSnapshot(data: unknown) {
    if (!data || typeof data !== 'object') {
      return
    }

    const dataObj = data as Record<string, unknown>

    if (Array.isArray(dataObj.channels)) {
      dataObj.channels.forEach((rawChannel: unknown) => {
        const channel = normalizeWsChannelPayload(rawChannel)
        if (channel) {
          channelStore.addChannel(channel)
        }
      })
    }

    if (Array.isArray(dataObj.channel_unreads)) {
      refreshes.clear()
      unreadStore.applySnapshot(dataObj.channel_unreads)
      for (const u of dataObj.channel_unreads as Array<RawUnreadData | null>) {
        const id = normalizeUnreadId(u?.channel_id)
        const n = toFinite(u?.unread_count) ?? toFinite(u?.msg_count) ?? 0
        if (id && n > 0 && toFinite(u?.mention_count) === undefined) void refreshChannelMentions(id)
      }
    }

    if (Array.isArray(dataObj.statuses)) {
      dataObj.statuses.forEach((rawStatus: unknown) => {
        handleStatusEntry(rawStatus)
      })
    }
  }

  /**
   * Handle the additive `resync_required` control event (see
   * docs/plans/production-safe-2026-12/contracts/realtime-delivery.md §4).
   *
   * The signal means the client may have missed events; it is not replayable
   * itself. Any reason, known or unknown, means "resync snapshot": refresh the
   * current channel and ask the server for a fresh `initial_load`.
   */
  function handleResyncRequired(data: unknown) {
    const now = Date.now()
    if (lastResyncRequestAt !== null && now - lastResyncRequestAt < RESYNC_COALESCE_MS) {
      log.debug('WebSocket resync_required coalesced')
      return
    }
    lastResyncRequestAt = now

    const payload = data && typeof data === 'object' ? (data as Record<string, unknown>) : {}
    const reason =
      typeof payload.reason === 'string' && payload.reason.length > 0 ? payload.reason : 'unknown'
    const connectionId =
      typeof payload.connection_id === 'string' ? payload.connection_id : undefined
    const lastSeq = typeof payload.last_seq === 'number' ? payload.last_seq : undefined

    log.warn('WebSocket resync_required; requesting a fresh snapshot', {
      reason,
      connection_id: connectionId,
      last_seq: lastSeq,
    })

    if (channelStore.currentChannelId) {
      messageStore.fetchMessages(channelStore.currentChannelId)
    }

    sendAction('reconnect', {})
  }

  function connect() {
    if (!authStore.token) {
      log.debug('No auth token, skipping WebSocket connection')
      return
    }

    toggleNetworkListeners(true)
    if (!syncOnline()) {
      updateConnectionStatus()
      return
    }

    if (ws.value?.readyState === WebSocket.OPEN) return

    // A previous connect() may have left a socket still CONNECTING (or
    // CLOSING). Detach its handlers BEFORE replacing it: the orphaned
    // socket keeps live onclose/onerror otherwise, and its late close
    // event would run the reconnect path and clobber the new socket's
    // state (#320).
    if (ws.value && ws.value.readyState !== WebSocket.OPEN) {
      ws.value.onclose = null
      ws.value.onerror = null
      ws.value.onopen = null
      ws.value.onmessage = null
      ws.value.close()
    }

    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
    const host = window.location.host
    // Align with Mattermost mobile websocket endpoint semantics.
    const params = new URLSearchParams()
    if (reconnectAttempts.value > 0 && wsConnectionId) {
      params.set('connection_id', wsConnectionId)
      if (wsLastSeq > 0) {
        params.set('sequence_number', String(wsLastSeq))
      }
    }
    const query = params.toString() ? `?${params.toString()}` : ''
    const configuredWsUrl = import.meta.env.VITE_WS_URL as string | undefined
    const websocketUrl = configuredWsUrl
      ? configuredWsUrl.replace(/\/+$/, '').endsWith('/api/v4/websocket')
        ? configuredWsUrl.replace(/\/+$/, '')
        : `${configuredWsUrl.replace(/\/+$/, '')}/api/v4/websocket`
      : `${protocol}//${host}/api/v4/websocket`
    const url = `${websocketUrl}${query}`

    try {
      // Browsers can't set Authorization headers for WebSocket handshakes.
      // Pass bearer token via Sec-WebSocket-Protocol.
      const socket = new WebSocket(url, [authStore.token])
      ws.value = socket

      socket.onopen = () => {
        const openedAfterReconnect = reconnectAttempts.value > 0
        log.debug('WebSocket connected')
        connected.value = true
        reconnectAttempts.value = 0
        reconnectAttempt.value = 0
        clearReconnectTimer()
        updateConnectionStatus()
        stopCountdown()

        // Resubscribe to channels
        subscriptions.value.forEach(cid => {
          send({
            type: 'command',
            event: 'subscribe_channel',
            channel_id: cid,
            data: {},
          })
        })

        // Trigger resync for current channel if needed
        if (channelStore.currentChannelId) {
          // Implement resync logic here or notify store
          // For now, simpler to just refetch messages if connection was lost for a while
          // or rely on 'after' cursor fetch.
          messageStore.fetchMessages(channelStore.currentChannelId)
        }

        if (!clientOffline()) retryPending()

        if (openedAfterReconnect) {
          // Non-reliable WS clients must explicitly request a reconnect snapshot.
          sendAction('reconnect', {})
          // `resync_required` is emitted before hello when a resume cannot be
          // satisfied. This open-time snapshot already covers that pre-hello
          // resync, so coalesce it instead of asking for a second snapshot.
          // The hello handler clears this marker: a later (post-hello) resync
          // signals loss after the snapshot and must trigger its own refresh.
          lastResyncRequestAt = Date.now()
        }
      }

      socket.onclose = event => {
        log.debug('WebSocket disconnected', event.code, event.reason)
        connected.value = false
        ws.value = null
        // Pin the outage start to the first close; failed automatic retries
        // must not reset the 5s/30s status thresholds.
        if (!disconnectedAt.value) {
          disconnectedAt.value = new Date()
        }
        reconnectAttempt.value++
        // Start the countdown before evaluating the status so the failed branch
        // can stop it instead of leaving a timer behind.
        startCountdown()
        updateConnectionStatus()

        const terminalAuthReason = classifyTerminalAuthClose(event)
        if (terminalAuthReason) {
          clearReconnectTimer()
          toggleNetworkListeners(false)
          reconnectAttempts.value = 0
          reconnectAttempt.value = 0
          stopCountdown()
          stopStatusTimer()
          resetLoads()
          const reason =
            terminalAuthReason === 'token_changed' && authStore.logoutAllInFlight
              ? 'logout_all'
              : terminalAuthReason
          if (authStore.token) void authStore.logout(reason)
          return
        }

        if (!authStore.token) {
          clearReconnectTimer()
          toggleNetworkListeners(false)
          reconnectAttempts.value = 0
          reconnectAttempt.value = 0
          stopCountdown()
          stopStatusTimer()
          resetLoads()
          return
        }

        if (e2eReconnectSuspended.value) {
          // The E2E helper intentionally keeps the transport down so the
          // reconnecting -> disconnected -> failed transitions are observable.
          // Only automatic reconnect scheduling is suppressed; the status timer
          // still advances those transitions.
          clearReconnectTimer()
          return
        }

        if (!networkOnline.value) {
          clearReconnectTimer()
          stopCountdown()
          updateConnectionStatus()
          return
        }

        // Attempt to reconnect
        if (reconnectAttempts.value < maxReconnectAttempts) {
          reconnectAttempts.value++
          // Exponential backoff with jitter
          const baseDelay = Math.min(1000 * Math.pow(1.5, reconnectAttempts.value), 30000)
          const jitter = Math.random() * 1000
          const delay = baseDelay + jitter

          log.debug(`Reconnecting in ${Math.round(delay)}ms...`)
          clearReconnectTimer()
          reconnectTimer = setTimeout(() => {
            if (!connected.value) connect()
          }, delay)
        }
      }

      socket.onerror = error => {
        log.error('WebSocket connection failed:', error)
        toast.error(
          'Real-time connection error',
          'The connection to the server was refused. Please check your network.'
        )
      }

      socket.onmessage = event => {
        try {
          const rawEnvelope: WsEnvelope = JSON.parse(event.data)
          const envelope = normalizeWsEnvelope(rawEnvelope)
          // Track highest sequence number for resumption
          if (typeof envelope.seq === 'number' && envelope.seq > wsLastSeq) {
            wsLastSeq = envelope.seq
          }
          handleMessage(envelope)
        } catch (e) {
          log.error('Failed to parse WebSocket message:', e)
        }
      }
    } catch (e) {
      log.error('Failed to create WebSocket:', e)
    }
  }

  function handleMessage(envelope: WsEnvelope) {
    // log.debug('WS Received:', envelope.event, envelope.data)

    switch (envelope.event) {
      case 'hello': {
        log.debug('WebSocket hello received', envelope.data)
        const data = envelope.data as Record<string, unknown> | undefined
        if (data && typeof data.connection_id === 'string') {
          if (data.connection_id !== wsConnectionId) {
            // The onmessage max-seq tracker runs before handleMessage, so this
            // hello can inherit a stale high sequence from the previous
            // connection. Reset it before recording the new connection id, or
            // the next resume URL would claim a sequence the new connection
            // never assigned.
            wsLastSeq = typeof envelope.seq === 'number' ? envelope.seq : 0
          }
          wsConnectionId = data.connection_id
        }
        // Hello ends the resume-resolution window. The open-time snapshot
        // marker only coalesces a pre-hello resync (resume failure); any
        // resync after hello is a live overflow and must refresh on its own.
        lastResyncRequestAt = null
        break
      }

      case 'resync_required':
        handleResyncRequired(envelope.data)
        break

      case 'initial_load':
        applyInitialLoadSnapshot(envelope.data)
        break

      // Mattermost standard / custom types
      case 'posted':
      case 'message_created':
      case 'post_created': // Fallback
      case 'message_posted':
      case 'thread_reply_created': {
        const post = normalizeWsPost(envelope.data, envelope.channel_id)
        if (!post) {
          break
        }
        // If it's a thread reply, logic might slightly differ (handled by store)
        messageStore.handleNewMessage(post)

        // Notifications handling (counters are handled by unread_counts_updated)
        if (
          post.channel_id !== channelStore.currentChannelId &&
          post.user_id !== authStore.user?.id
        ) {
          const channel = channelStore.channels.find(c => c.id === post.channel_id)
          const channelName = channel?.name || 'Unknown Channel'
          const senderName = post.username || 'Someone'
          const title = `#${channelName} - ${senderName}`
          const target = { channelId: post.channel_id, postId: post.id }

          if (typeof Notification === 'undefined') break
          if (Notification.permission === 'granted') {
            showDesktopNotification(title, post.message, target)
          } else if (Notification.permission !== 'denied') {
            Notification.requestPermission().then(p => {
              if (p === 'granted') {
                notifyPerm()
                showDesktopNotification(title, post.message, target)
              }
            })
          }
        }
        break
      }

      case 'message_updated':
      case 'post_edited': // Fallback
      case 'thread_reply_updated':
        if (envelope.data && typeof envelope.data === 'object' && 'id' in envelope.data) {
          // Partial update or full post?
          // Backend sends { id, reply_count_inc, last_reply_at } for thread updates
          // Or full post for edits.
          // Store needs to handle both.
          messageStore.handleMessageUpdate(envelope.data)
        }
        break

      case 'message_deleted':
      case 'post_deleted': // Fallback
      case 'thread_reply_deleted':
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const postId = dataObj.post_id ?? dataObj.id
          if (postId) {
            messageStore.handleMessageDelete(String(postId))
          }
        }
        break

      case 'reaction_added':
        {
          const reaction = normalizeWsReactionPayload(envelope.data)
          if (reaction) {
            messageStore.handleReactionAdded(reaction)
          }
        }
        break

      case 'reaction_removed':
        {
          const reaction = normalizeWsReactionPayload(envelope.data)
          if (reaction) {
            messageStore.handleReactionRemoved(reaction)
          }
        }
        break

      case 'agent_stream_chunk': {
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const postId = String(dataObj.post_id || '')
          const channelId = String(
            dataObj.channel_id || envelope.channel_id || envelope.broadcast?.channel_id || ''
          )
          const content = String(dataObj.content || '')
          const agentId = String(dataObj.agent_id || '')
          if (postId && channelId) {
            messageStore.handleAgentStreamChunk(postId, channelId, content, agentId)
          }
        }
        break
      }

      case 'agent_stream_complete': {
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const postId = String(dataObj.post_id || '')
          const channelId = String(
            dataObj.channel_id || envelope.channel_id || envelope.broadcast?.channel_id || ''
          )
          if (postId && channelId) {
            messageStore.handleAgentStreamComplete(postId, channelId)
          }
        }
        break
      }

      case 'agent_stream_error': {
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const postId = String(dataObj.post_id || '')
          const channelId = String(
            dataObj.channel_id || envelope.channel_id || envelope.broadcast?.channel_id || ''
          )
          const errorMessage = String(dataObj.message || 'Unknown error')
          if (postId && channelId) {
            messageStore.handleAgentStreamError(postId, channelId, errorMessage)
          }
        }
        break
      }

      case 'agent_error': {
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const channelId = String(
            dataObj.channel_id || envelope.channel_id || envelope.broadcast?.channel_id || ''
          )
          const errorMessage = String(dataObj.message || 'Agent error')
          const agentId = String(dataObj.agent_id || '')
          if (channelId) {
            messageStore.handleAgentError(channelId, errorMessage, agentId)
          }
        }
        break
      }

      case 'user_typing':
      case 'typing': // Compatibility with some mobile clients
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const typingChannelId =
            envelope.channel_id || envelope.broadcast?.channel_id || dataObj.channel_id
          if (!typingChannelId) {
            break
          }
          presenceStore.addTypingUser(
            String(dataObj.user_id || ''),
            String(dataObj.display_name || dataObj.username || 'Someone'),
            String(typingChannelId),
            dataObj.thread_root_id as string | undefined
          )
        }
        break

      case 'user_typing_stop':
      case 'stop_typing':
        if (envelope.data && typeof envelope.data === 'object') {
          const dataObj = envelope.data as Record<string, unknown>
          const typingChannelId =
            envelope.channel_id || envelope.broadcast?.channel_id || dataObj.channel_id
          if (!typingChannelId) {
            break
          }
          presenceStore.removeTypingUser(
            String(dataObj.user_id || ''),
            String(typingChannelId),
            dataObj.thread_root_id as string | undefined
          )
        }
        break

      case 'user_presence': {
        const entry = parseWsPresenceEntry(envelope.data)
        if (entry) presenceStore.updatePresenceFromEvent(entry.userId, entry.status)
        // user_presence carries no custom metadata; sync self without touching status fields.
        if (entry && isSelf(entry.userId)) {
          userSummary.applyUserStatusSnapshot({ userId: entry.userId, presence: entry.status })
          authStore.syncUserStatusSnapshot({ status: entry.status })
        }
        break
      }

      case 'status_change':
        handleStatusEntry(envelope.data)
        break

      case 'channel_deleted':
      case 'channel_restored':
      case 'channel_created': {
        const channelId = resolveWsChannelId(asWsRecord(envelope.data), envelope)
        if (!channelId) break
        if (envelope.event === 'channel_deleted') {
          channelStore.removeChannel(channelId)
          unreadStore.clearChannelUnread(channelId)
        } else void hydrateChannel(channelId)
        break
      }

      case 'channel_updated': {
        const channel = parseWsChannelUpdated(envelope.data)
        if (channel) upsertChannel(channel)
        break
      }
      case 'user_added': {
        const data = asWsRecord(envelope.data)
        const selfId = normalizeUnreadId(authStore.user?.id)
        const channelId = resolveWsChannelId(data, envelope)
        if (selfId && channelId && normalizeUnreadId(data?.user_id) === selfId)
          void hydrateChannel(channelId)
        break
      }

      case 'channel_viewed': {
        const data = envelope.data as Record<string, unknown> | undefined
        const channelId = normalizeUnreadId(data?.channel_id)
        if (channelId) refreshes.delete(channelId)
        if (channelId) unreadStore.clearChannelUnread(channelId)
        break
      }

      case 'activity_created': {
        const activityPayload = normalizeWsActivityPayload(envelope.data)
        if (activityPayload) {
          // addActivity increments the unread counter for unread entries.
          const activity = transformActivity(activityPayload)
          // Respect the feed's active filter: a realtime event for another
          // type must not leak into a filtered feed.
          const activeFilter = activityStore.filter
          if (!activeFilter || activeFilter === activity.type) {
            activityStore.addActivity(activity)
          }
        }
        break
      }

      case 'activity_read': {
        if (!envelope.data || typeof envelope.data !== 'object') {
          break
        }
        const dataObj = envelope.data as Record<string, unknown>
        if (dataObj.all_read === true) {
          activityStore.markAllActivitiesRead()
          break
        }
        for (const activityId of extractActivityReadIds(dataObj)) {
          activityStore.markActivityRead(activityId)
        }
        break
      }

      case 'unread_counts_updated': {
        if (!envelope.data || typeof envelope.data !== 'object') break
        const data = envelope.data as Record<string, unknown>
        const channelId = normalizeUnreadId(data.channel_id)
        const unread = toFinite(data.unread_count) ?? toFinite(data.msg_count)
        if (!channelId || unread === undefined) break
        const mention = toFinite(data.mention_count)
        refreshes.delete(channelId)
        unreadStore.handleUnreadUpdate({
          channel_id: channelId,
          team_id: normalizeUnreadId(data.team_id) ?? '',
          unread_count: unread,
          ...(mention !== undefined ? { mention_count: mention } : {}),
        })
        if (mention === undefined && unread > 0) void refreshChannelMentions(channelId)
        break
      }

      case 'post_unread': {
        if (envelope.data) {
          const payload = normalizeIdsDeep(envelope.data) as ChannelUnreadAt
          refreshes.delete(normalizeUnreadId(payload.channel_id) ?? '')
          unreadStore.applyPostUnread(payload)
        }
        break
      }

      case 'error':
        log.error('WS Error:', envelope.data)
        break
    }

    // Notify listeners
    const eventListeners = listeners.value[envelope.event]
    if (eventListeners) {
      eventListeners.forEach(cb => cb(envelope.data))
    }
  }

  function disconnect() {
    toggleNetworkListeners(false)
    syncOnline()
    clearReconnectTimer()
    stopCountdown()
    stopStatusTimer()
    // An explicit disconnect (including the UI's retry handler) ends any
    // E2E-suspended observation window; the following connect() must be real.
    e2eReconnectSuspended.value = false
    if (ws.value) {
      // Detach handlers BEFORE closing: a real browser still delivers a close
      // event after a client-side close(), and the onclose handler must not
      // run the reconnect path for an intentional disconnect (#320).
      ws.value.onclose = null
      ws.value.onerror = null
      ws.value.onopen = null
      ws.value.onmessage = null
      ws.value.close()
      ws.value = null
    }
    connected.value = false
    reconnectAttempts.value = 0
    reconnectAttempt.value = 0
    disconnectedAt.value = null
    subscriptions.value.clear()
    wsConnectionId = null
    wsLastSeq = 0
    lastResyncRequestAt = null
    resetLoads()
    updateConnectionStatus()
  }

  function send(envelope: ClientEnvelope) {
    if (ws.value && connected.value) {
      ws.value.send(JSON.stringify(envelope))
    }
  }

  function sendAction(action: string, data: Record<string, unknown>) {
    if (ws.value && connected.value) {
      ws.value.send(
        JSON.stringify({
          action,
          seq: actionSeq++,
          data,
        })
      )
    }
  }

  function subscribe(channelId: string) {
    if (!subscriptions.value.has(channelId)) {
      subscriptions.value.add(channelId)
      send({
        type: 'command',
        event: 'subscribe_channel',
        channel_id: channelId,
        data: {},
      })
    }
  }

  function unsubscribe(channelId: string) {
    if (subscriptions.value.has(channelId)) {
      subscriptions.value.delete(channelId)
      send({
        type: 'command',
        event: 'unsubscribe_channel',
        channel_id: channelId,
        data: {},
      })
    }
  }

  function sendTyping(channelId: string, threadRootId?: string) {
    // Match Mattermost web/mobile typing command format.
    sendAction('user_typing', {
      channel_id: channelId,
      parent_id: threadRootId,
    })
  }

  function sendStopTyping(channelId: string, threadRootId?: string) {
    sendAction('user_typing_stop', {
      channel_id: channelId,
      parent_id: threadRootId,
    })
  }

  async function sendMessage(
    channelId: string,
    content: string,
    rootId?: string,
    fileIds: string[] = []
  ) {
    const clientMsgId = crypto.randomUUID()
    const authStore = useAuthStore()
    const messageStore = useMessageStore()
    const offline = clientOffline()

    // Create temp message for optimistic UI
    const tempMsg: Message = {
      id: clientMsgId,
      channelId,
      userId: authStore.user?.id || '',
      username: authStore.user?.username || 'Me',
      avatarUrl: authStore.user?.avatar_url,
      content,
      timestamp: new Date().toISOString(),
      reactions: [],
      files: [],
      isPinned: false,
      isSaved: false,
      status: offline ? 'queued' : 'sending',
      clientMsgId,
      pendingFileIds: fileIds,
      rootId,
      seq: 0, // Will be assigned by server
    }

    messageStore.addOptimisticMessage(tempMsg)

    if (offline) {
      return
    }

    try {
      const { data: post } = await postsApi.create({
        channel_id: channelId,
        message: content,
        root_post_id: rootId,
        file_ids: fileIds,
        client_msg_id: clientMsgId,
      })

      // Convert server Post to frontend Message using store helper
      const finalMsg = postToMessage(post)
      messageStore.updateOptimisticMessage(clientMsgId, finalMsg)
    } catch (error) {
      log.error('Failed to send message via REST:', error)
      const list = rootId
        ? messageStore.repliesByThread?.[rootId]
        : messageStore.messagesByChannel[channelId]
      const msg = (list || []).find(m => m.clientMsgId === clientMsgId || m.id === clientMsgId)
      if (msg && msg.status !== 'delivered') {
        msg.status = clientOffline() ? 'queued' : 'failed'
      }
    }
  }

  function sendPresence(status: string) {
    send({
      type: 'command',
      event: 'presence',
      data: { status },
    })
  }

  function onEvent(event: string, callback: WsListener) {
    if (!listeners.value[event]) {
      listeners.value[event] = new Set()
    }
    listeners.value[event].add(callback)
  }

  function offEvent(event: string, callback: WsListener) {
    if (listeners.value[event]) {
      listeners.value[event].delete(callback)
    }
  }

  return {
    connected,
    connectionStatus,
    disconnectedAt,
    reconnectAttempt,
    nextRetryIn,
    connectionError,
    isOnline: networkOnline,
    connect,
    disconnect,
    subscribe,
    unsubscribe,
    sendTyping,
    sendStopTyping,
    sendMessage,
    sendPresence,
    onEvent,
    offEvent,
  }
}

/**
 * E2E-only transport controls, consumed by src/e2e/testHelpers.ts.
 *
 * `setE2EReconnectSuspended` only gates the automatic reconnect timers; an
 * explicit `connect()` (the UI retry button or the helper) still runs. These
 * functions are never attached to `window` in a production build.
 */
export function setE2EReconnectSuspended(suspended: boolean) {
  e2eReconnectSuspended.value = suspended
}

/**
 * Make the next `connect()` behave like a real reconnect (resume query params
 * and the `reconnect` snapshot request). Used only by the E2E helper, whose
 * forced close never increments the normal retry counter.
 */
export function prepareE2EReconnect() {
  if (reconnectAttempts.value === 0) {
    reconnectAttempts.value = 1
  }
}

export function closeE2EWebSocket() {
  ws.value?.close()
}
