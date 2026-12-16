import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { ref } from 'vue'
import type { AuthUser } from '@/core/entities/Auth'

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
const clientGet = vi.fn()
const clientPost = vi.fn()
const v4ApiPost = vi.fn()
const logoutAllSessions = vi.fn()
const updateUser = vi.fn()
const loadConfig = vi.fn()
const routeQuery = ref<Record<string, string>>({})

vi.mock('@vueuse/core', () => ({
  useSessionStorage: (_key: string, initialValue: string) => ref(initialValue),
}))

vi.mock('@/composables/useUserSummary', () => ({
  clearUserSummaryCache,
}))

vi.mock('@/features/presence', () => ({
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

vi.mock('@/features/ui/stores/uiStore', () => ({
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

vi.mock('@/features/theme/stores/themeStore', () => ({
  useThemeStore: () => ({
    syncFromServer: syncTheme,
  }),
}))

vi.mock('@/api/client', () => ({
  default: {
    post: clientPost,
    get: clientGet,
    put: vi.fn(),
    delete: vi.fn(),
  },
  v4Api: {
    post: v4ApiPost,
    get: vi.fn(),
    put: vi.fn(),
    delete: vi.fn(),
  },
}))

vi.mock('@/api/users', () => ({
  usersApi: {
    logoutAllSessions,
    update: updateUser,
  },
}))

vi.mock('vue-router', () => ({
  useRoute: () => ({
    query: routeQuery.value,
  }),
}))

vi.mock('@/features/config/stores/configStore', () => ({
  useConfigStore: () => ({
    config: {
      authentication: {
        enable_sso: false,
        require_sso: false,
      },
    },
    siteConfig: {
      site_name: 'RustChat',
    },
    loadConfig,
  }),
}))

describe('auth session reason and failure handling', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    sessionStorage.clear()
    clientPost.mockResolvedValue({ data: { status: 'OK' } })
    clientGet.mockResolvedValue({ data: {} })
    v4ApiPost.mockResolvedValue({ data: { status: 'OK' } })
    logoutAllSessions.mockResolvedValue({ data: { status: 'OK' } })
    loadConfig.mockResolvedValue(undefined)
    vi.stubGlobal('window', {
      location: {
        pathname: '/',
        replace: replaceLocation,
      },
    })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('clears the active presence path and user summary cache on manual logout', async () => {
    const { useAuthStore } = await import('./stores/authStore')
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
    expect(sessionStorage.getItem('auth_logout_reason')).toBeNull()
    expect(String(replaceLocation.mock.calls[0]?.[0])).not.toContain('token-value')
  })

  it('persists the expired reason and clears local state without calling logout with a dead token', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'expired-token-value'
    await store.logout('expired')

    expect(store.logoutReason).toBe('expired')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('expired')
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(clientPost).not.toHaveBeenCalledWith('/auth/logout')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
    expect(replaceLocation).not.toHaveBeenCalledWith(expect.stringContaining('expired-token-value'))
  })

  it('persists the revoked reason from terminal websocket closes', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'revoked-token-value'
    await store.logout('revoked')

    expect(store.logoutReason).toBe('revoked')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('revoked')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('clears a stale logout notice on successful login', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = 'expired'
    sessionStorage.setItem('auth_logout_reason', 'expired')
    clientPost.mockResolvedValueOnce({
      data: { token: 'fresh-token', user: { id: 'user-1', username: 'alice' } },
    })
    clientGet.mockResolvedValueOnce({
      data: { id: 'user-1', username: 'alice' },
    })

    await store.login({ email: 'alice@example.test', password: '' })

    expect(store.logoutReason).toBeNull()
    expect(sessionStorage.getItem('auth_logout_reason')).toBeNull()
  })

  it('keeps the session on transient fetchMe network and 5xx failures', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'live-token'
    store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    clientGet.mockRejectedValueOnce(new Error('network down'))
    await store.fetchMe()
    expect(store.token).toBe('live-token')
    expect(store.user?.id).toBe('user-1')
    expect(store.logoutReason).toBeNull()

    clientGet.mockRejectedValueOnce(Object.assign(new Error('server error'), { status: 503 }))
    await store.fetchMe()
    expect(store.token).toBe('live-token')
    expect(store.user?.id).toBe('user-1')
    expect(replaceLocation).not.toHaveBeenCalled()
    expect(JSON.stringify(warnSpy.mock.calls)).not.toContain('live-token')
    warnSpy.mockRestore()
  })

  it('ends the session with the expired reason on a 401 fetchMe response', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'stale-token'
    clientGet.mockRejectedValueOnce(Object.assign(new Error('unauthorized'), { status: 401 }))
    await store.fetchMe()

    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('expired')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('expired')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('logout-all calls the v4 endpoint, clears the local session and persists a clear reason', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'all-devices-token'
    await store.logoutAllDevices()

    expect(logoutAllSessions).toHaveBeenCalledTimes(1)
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('logout_all')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('logout_all')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('logout-all surfaces API failures without clearing the local session', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()

    store.token = 'all-devices-token'
    store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
    logoutAllSessions.mockRejectedValueOnce(new Error('server unavailable'))

    await expect(store.logoutAllDevices()).rejects.toThrow('server unavailable')
    expect(store.token).toBe('all-devices-token')
    expect(store.user?.id).toBe('user-1')
    expect(replaceLocation).not.toHaveBeenCalled()
  })

  it('never logs the auth token when notifying the server of logout fails', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    clientPost.mockRejectedValueOnce(new Error('network down'))

    store.token = 'super-secret-token'
    await store.logout('manual')

    expect(JSON.stringify(errorSpy.mock.calls)).not.toContain('super-secret-token')
    errorSpy.mockRestore()
  })

  it('usersApi.logoutAllSessions posts to the v4 revoke-all endpoint', async () => {
    const actual = await vi.importActual<typeof import('@/api/users')>('@/api/users')

    await actual.usersApi.logoutAllSessions()

    expect(v4ApiPost).toHaveBeenCalledWith('/users/sessions/revoke/all')
  })
})

describe('session notices and logout-all settings UI', () => {
  let pinia: ReturnType<typeof createPinia>

  beforeEach(() => {
    pinia = createPinia()
    setActivePinia(pinia)
    vi.clearAllMocks()
    sessionStorage.clear()
    routeQuery.value = {}
    loadConfig.mockResolvedValue(undefined)
  })

  it.each([
    ['expired', 'Session expired'],
    ['revoked', 'Session revoked'],
    ['logout_all', 'Signed out everywhere'],
  ] as const)('renders an accessible notice for %s logout reason', async (reason, title) => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = reason
    const { default: LoginView } = await import('@/views/auth/LoginView.vue')

    const wrapper = mount(LoginView, {
      global: {
        plugins: [pinia],
        stubs: { RouterLink: true },
      },
    })
    await flushPromises()

    const notice = wrapper.get('[data-testid="session-notice"]')
    expect(notice.attributes('role')).toBe('alert')
    expect(notice.text()).toContain(title)
  })

  it('renders the OAuth failure notice from the login route query', async () => {
    routeQuery.value = { error: 'oauth_failed' }
    const { default: LoginView } = await import('@/views/auth/LoginView.vue')

    const wrapper = mount(LoginView, {
      global: {
        plugins: [pinia],
        stubs: { RouterLink: true },
      },
    })
    await flushPromises()

    expect(wrapper.get('[data-testid="session-notice"]').text()).toContain('Single sign-on failed')
  })

  it('calls logoutAllDevices from the profile settings control', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.user = { id: 'user-1', username: 'alice', role: 'member' } as unknown as AuthUser
    const logoutSpy = vi.spyOn(store, 'logoutAllDevices').mockResolvedValue()
    const { default: ProfileTab } = await import('@/components/settings/profile/ProfileTab.vue')

    const wrapper = mount(ProfileTab, {
      global: { plugins: [pinia] },
    })
    const button = wrapper.get('[data-testid="logout-all-button"]')
    expect(button.text()).toContain('Log out of all devices')
    await button.trigger('click')
    await flushPromises()

    expect(logoutSpy).toHaveBeenCalledTimes(1)
  })

  it('shows a visible error when logout-all fails', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.user = { id: 'user-1', username: 'alice', role: 'member' } as unknown as AuthUser
    vi.spyOn(store, 'logoutAllDevices').mockRejectedValue(new Error('server unavailable'))
    const { default: ProfileTab } = await import('@/components/settings/profile/ProfileTab.vue')

    const wrapper = mount(ProfileTab, {
      global: { plugins: [pinia] },
    })
    await wrapper.get('[data-testid="logout-all-button"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('server unavailable')
  })
})
