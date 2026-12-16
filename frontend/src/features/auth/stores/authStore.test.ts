import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { ref } from 'vue'

const resetMessages = vi.fn()
const clearChannels = vi.fn()
const clearUnreads = vi.fn()
const clearPresence = vi.fn()
const clearTeams = vi.fn()
const clearPreferences = vi.fn()
const clearUserSummaryCache = vi.fn()
const closeVideoCall = vi.fn()
const closeRhs = vi.fn()
const closeSettings = vi.fn()
const closeLhs = vi.fn()
const resetCalls = vi.fn()
const syncTheme = vi.fn()
const replaceLocation = vi.fn()
const detachCurrentDevice = vi.fn()
const revokePost = vi.fn()

vi.mock('@/features/notifications/notificationRuntime', () => ({ detachCurrentDevice }))

vi.mock('@vueuse/core', () => ({
  useSessionStorage: (_key: string, initialValue: string) => ref(initialValue),
}))

vi.mock('../../../composables/useUserSummary', () => ({
  clearUserSummaryCache,
}))

vi.mock('../../presence', () => ({
  usePresenceStore: () => ({
    clear: clearPresence,
  }),
}))

vi.mock('@/features/messages/stores/messageStore', () => ({
  useMessageStore: () => ({
    resetSessionState: resetMessages,
  }),
}))

vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => ({
    clearChannels,
  }),
}))

vi.mock('@/features/unreads/stores/unreadStore', () => ({
  useUnreadStore: () => ({
    clearAllState: clearUnreads,
  }),
}))

vi.mock('@/features/teams/stores/teamStore', () => ({
  useTeamStore: () => ({
    clear: clearTeams,
  }),
}))

vi.mock('@/features/channels/stores/channelPreferencesStore', () => ({
  useChannelPreferencesStore: () => ({
    clearState: clearPreferences,
  }),
}))

vi.mock('../../ui/stores/uiStore', () => ({
  useUIStore: () => ({
    closeVideoCall,
    closeRhs,
    closeSettings,
    closeLhs,
  }),
}))

vi.mock('@/features/calls', () => ({
  useCallsStore: () => ({
    resetSessionState: resetCalls,
  }),
}))

vi.mock('../../theme/stores/themeStore', () => ({
  useThemeStore: () => ({
    syncFromServer: syncTheme,
  }),
}))

vi.mock('../../../api/client', () => ({
  default: {
    post: vi.fn(),
    get: vi.fn(),
    put: vi.fn(),
  },
  sessionRevokeApi: { post: revokePost },
}))

describe('auth logout session cleanup', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    detachCurrentDevice.mockReset()
    detachCurrentDevice.mockResolvedValue(true)
    revokePost.mockReset()
    ;(globalThis as any).localStorage = {
      setItem: vi.fn(),
    }
    ;(globalThis as any).document = {
      cookie: '',
    }
    ;(globalThis as any).window = {
      location: {
        pathname: '/',
        replace: replaceLocation,
      },
    }
  })

  it('clears the active presence path and user summary cache on logout', async () => {
    const { useAuthStore } = await import('./authStore')
    const store = useAuthStore()

    store.token = 'token-value'
    await store.logout()

    expect(clearPresence).toHaveBeenCalledTimes(1)
    expect(clearUserSummaryCache).toHaveBeenCalledTimes(1)
    expect(resetMessages).toHaveBeenCalledTimes(1)
    expect(clearChannels).toHaveBeenCalledTimes(1)
    expect(clearUnreads).toHaveBeenCalledTimes(1)
    expect(clearTeams).toHaveBeenCalledTimes(1)
    expect(clearPreferences).toHaveBeenCalledTimes(1)
    expect(resetCalls).toHaveBeenCalledTimes(1)
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('still clears session state when device detach rejects during logout', async () => {
    detachCurrentDevice.mockRejectedValueOnce(new Error('detach failed'))
    const { useAuthStore } = await import('./authStore')
    const store = useAuthStore()
    store.token = 'token-value'
    store.user = { id: 'user-1', username: 'alice' } as never

    await expect(store.logout()).resolves.toBeUndefined()

    expect(detachCurrentDevice).toHaveBeenCalledWith({ token: 'token-value' })
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(clearPresence).toHaveBeenCalledTimes(1)
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('still revokes sessions and clears state when detach rejects during logout-all', async () => {
    detachCurrentDevice.mockRejectedValueOnce(new Error('detach failed'))
    revokePost.mockResolvedValueOnce({ data: { status: 'OK' } })
    const { useAuthStore } = await import('./authStore')
    const store = useAuthStore()
    store.token = 'token-value'
    store.user = { id: 'user-1', username: 'alice' } as never

    await expect(store.logoutAllDevices()).resolves.toBeUndefined()

    expect(detachCurrentDevice).toHaveBeenCalledTimes(1)
    expect(revokePost).toHaveBeenCalledWith('/users/sessions/revoke/all')
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('logout_all')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })
})
