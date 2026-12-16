import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { ref } from 'vue'
import type { AuthUser } from '@/core/entities/Auth'
import { HttpError } from '@/api/http/errors'

type ClientModule = typeof import('@/api/client')
let api: ClientModule['default']
let sessionRevokeApi: ClientModule['sessionRevokeApi']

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
const loadConfig = vi.fn()
const routeQuery = ref<Record<string, string>>({})
const authConfig = { enableSso: false, requireSso: false }

vi.mock('@vueuse/core', () => ({
  useSessionStorage: (_key: string, initialValue: string) => ref(initialValue),
}))
vi.mock('@/composables/useUserSummary', () => ({ clearUserSummaryCache }))

vi.mock('@/features/presence', () => ({ usePresenceStore: () => ({ clear: clearPresence }) }))
vi.mock('@/features/messages/stores/messageStore', () => ({
  useMessageStore: () => ({ resetSessionState: resetMessages }),
}))

vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => ({ clearChannels }),
}))
vi.mock('@/features/unreads/stores/unreadStore', () => ({
  useUnreadStore: () => ({ clearAllState: clearUnreads }),
}))

vi.mock('@/features/teams/stores/teamStore', () => ({
  useTeamStore: () => ({ clear: clearTeams }),
}))

vi.mock('@/features/channels/stores/channelPreferencesStore', () => ({
  useChannelPreferencesStore: () => ({ clearState: clearPreferences }),
}))

vi.mock('@/features/ui/stores/uiStore', () => ({
  useUIStore: () => ({ closeVideoCall, closeRhs, closeSettings, closeLhs }),
}))
vi.mock('@/features/calls', () => ({
  useCallsStore: () => ({ resetSessionState: resetCalls }),
}))

vi.mock('@/features/theme/stores/themeStore', () => ({
  useThemeStore: () => ({ syncFromServer: syncTheme }),
}))

vi.mock('vue-router', () => ({ useRoute: () => ({ query: routeQuery.value }) }))

vi.mock('@/features/config/stores/configStore', () => ({
  useConfigStore: () => ({
    config: {
      authentication: { enable_sso: authConfig.enableSso, require_sso: authConfig.requireSso },
    },
    siteConfig: { site_name: 'RustChat' },
    loadConfig,
  }),
}))

function jsonResponse(status: number, body: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: status === 401 ? 'Unauthorized' : 'Error',
    headers: new Headers({ 'content-type': 'application/json' }),
    json: async () => body,
    text: async () => JSON.stringify(body),
  } as Response
}

describe('auth session reason and failure handling', () => {
  beforeEach(async () => {
    if (!api) {
      const clientModule = await import('@/api/client')
      api = clientModule.default
      sessionRevokeApi = clientModule.sessionRevokeApi
    }
    setActivePinia(createPinia())
    vi.clearAllMocks()
    sessionStorage.clear()
    clientPost.mockReset()
    clientPost.mockResolvedValue({ data: { status: 'OK' } })
    clientGet.mockReset()
    clientGet.mockResolvedValue({ data: {} })
    loadConfig.mockResolvedValue(undefined)
    vi.spyOn(api, 'post').mockImplementation(clientPost as never)
    vi.spyOn(api, 'get').mockImplementation(clientGet as never)
    vi.stubGlobal('window', {
      location: {
        pathname: '/',
        replace: replaceLocation,
      },
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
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

  it.each(['expired', 'revoked', 'deactivated', 'token_changed'] as const)(
    'persists the %s reason and clears local state without notifying logout',
    async reason => {
      const { useAuthStore } = await import('./stores/authStore')
      const store = useAuthStore()
      const token = `${reason}-token-value`
      store.token = token
      store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
      await store.logout(reason)
      expect(store.logoutReason).toBe(reason)
      expect(sessionStorage.getItem('auth_logout_reason')).toBe(reason)
      expect(store.token).toBe('')
      expect(store.user).toBeNull()
      expect(clientPost).not.toHaveBeenCalledWith('/auth/logout')
      expect(replaceLocation).toHaveBeenCalledWith('/login')
      expect(replaceLocation).not.toHaveBeenCalledWith(expect.stringContaining(token))
    }
  )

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

  it('keeps session on transient fetchMe failures and expires on 401', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'live-token'
    store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    clientGet.mockRejectedValueOnce(new Error('network down'))
    await store.fetchMe()
    expect(store.token).toBe('live-token')
    expect(store.logoutReason).toBeNull()
    clientGet.mockRejectedValueOnce(Object.assign(new Error('server error'), { status: 503 }))
    await store.fetchMe()
    expect(store.token).toBe('live-token')
    expect(JSON.stringify(warnSpy.mock.calls)).not.toContain('live-token')
    clientGet.mockRejectedValueOnce(Object.assign(new Error('unauthorized'), { status: 401 }))
    await store.fetchMe()
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('expired')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('expired')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
    warnSpy.mockRestore()
  })

  it('logout-all calls the v4 endpoint, clears the local session and persists a clear reason', async () => {
    const postSpy = vi
      .spyOn(sessionRevokeApi, 'post')
      .mockResolvedValue({ data: { status: 'OK' } } as never)
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'all-devices-token'
    await store.logoutAllDevices()
    expect(postSpy).toHaveBeenCalledWith('/users/sessions/revoke/all')
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('logout_all')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('logout_all')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('logout-all surfaces API failures without clearing the local session', async () => {
    vi.spyOn(sessionRevokeApi, 'post').mockRejectedValueOnce(new Error('server unavailable'))
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'all-devices-token'
    store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
    await expect(store.logoutAllDevices()).rejects.toThrow('server unavailable')
    expect(store.token).toBe('all-devices-token')
    expect(store.user?.id).toBe('user-1')
    expect(store.logoutReason).toBeNull()
    expect(sessionStorage.getItem('auth_logout_reason')).toBeNull()
    expect(replaceLocation).not.toHaveBeenCalled()
  })

  it('ends the session with expired when revoke-all returns 401', async () => {
    vi.restoreAllMocks()
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(jsonResponse(401, { message: 'expired' })))
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'revoke-all-token'
    store.user = { id: 'user-1', username: 'alice' } as unknown as AuthUser
    await store.logoutAllDevices()
    expect(store.token).toBe('')
    expect(store.user).toBeNull()
    expect(store.logoutReason).toBe('expired')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('expired')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('still logs out normally on other authenticated 401s during revoke-all', async () => {
    vi.restoreAllMocks()
    let resolveRevoke!: (response: Response) => void
    const revokeResponse = new Promise<Response>(resolve => (resolveRevoke = resolve))
    vi.stubGlobal(
      'fetch',
      vi.fn((url: string) =>
        url.includes('/users/sessions/revoke/all')
          ? revokeResponse
          : Promise.resolve(jsonResponse(401, { message: 'token expired' }))
      )
    )
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'live-token'
    const revoke = store.logoutAllDevices()
    expect(store.logoutAllInFlight).toBe(true)
    await expect(api.get('/auth/me')).rejects.toMatchObject({ status: 401 })
    await flushPromises()
    expect(store.token).toBe('')
    expect(store.logoutReason).toBe('expired')
    resolveRevoke(jsonResponse(200, { status: 'OK' }))
    await revoke
    expect(store.logoutReason).toBe('expired')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
  })

  it('does not overwrite logout_all when the terminal logout happens during revoke-all', async () => {
    vi.restoreAllMocks()
    let resolveRevoke!: (response: Response) => void
    const revokeResponse = new Promise<Response>(resolve => (resolveRevoke = resolve))
    vi.stubGlobal(
      'fetch',
      vi.fn(() => revokeResponse)
    )
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.token = 'revoke-all-token'
    const revoke = store.logoutAllDevices()
    expect(store.logoutAllInFlight).toBe(true)
    await store.logout('logout_all')
    resolveRevoke(jsonResponse(200, { status: 'OK' }))
    await revoke
    expect(store.logoutAllInFlight).toBe(false)
    expect(store.logoutReason).toBe('logout_all')
    expect(store.token).toBe('')
    expect(replaceLocation).toHaveBeenCalledTimes(1)
  })

  it('only logs out authenticated 401 responses, not failed logins', async () => {
    vi.restoreAllMocks()
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(jsonResponse(401, { message: 'bad auth' })))
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    const logoutSpy = vi.spyOn(store, 'logout')
    store.token = ''
    await expect(
      api.post('/auth/login', { email: 'a@b.test', password: '' })
    ).rejects.toMatchObject({ status: 401 })
    expect(logoutSpy).not.toHaveBeenCalled()
    expect(store.logoutReason).toBeNull()
    store.token = 'live-token'
    await expect(api.get('/auth/me')).rejects.toMatchObject({ status: 401 })
    await flushPromises()
    expect(store.token).toBe('')
    expect(store.logoutReason).toBe('expired')
    expect(sessionStorage.getItem('auth_logout_reason')).toBe('expired')
    expect(replaceLocation).toHaveBeenCalledWith('/login')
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
})

describe('session notices and logout-all settings UI', () => {
  let pinia: ReturnType<typeof createPinia>

  async function mountLoginView(attachTo?: HTMLElement) {
    const { default: LoginView } = await import('@/views/auth/LoginView.vue')
    return mount(LoginView, {
      ...(attachTo ? { attachTo } : {}),
      global: { plugins: [pinia], stubs: { RouterLink: true } },
    })
  }

  beforeEach(() => {
    pinia = createPinia()
    setActivePinia(pinia)
    vi.clearAllMocks()
    sessionStorage.clear()
    routeQuery.value = {}
    authConfig.enableSso = false
    authConfig.requireSso = false
    loadConfig.mockResolvedValue(undefined)
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it.each([
    ['expired', 'Session expired', 'session has expired'],
    ['revoked', 'Session revoked', 'session was revoked'],
    ['deactivated', 'Account deactivated', 'account has been deactivated'],
    ['token_changed', 'Session ended after a security change', 'security settings changed'],
    ['logout_all', 'Signed out everywhere', 'signed out on all devices'],
  ] as const)(
    'renders an accessible notice and alertdialog for %s logout reason',
    async (reason, title, detail) => {
      const { useAuthStore } = await import('./stores/authStore')
      const store = useAuthStore()
      store.logoutReason = reason
      const wrapper = await mountLoginView()
      await flushPromises()
      const notice = wrapper.get('[data-testid="session-notice"]')
      expect(notice.attributes('role')).toBeUndefined()
      expect(notice.attributes('aria-hidden')).toBe('true')
      expect(notice.text()).toContain(title)
      expect(notice.text()).toContain(detail)
      const dialog = wrapper.get('[role="alertdialog"]')
      expect(dialog.attributes('aria-modal')).toBe('true')
      expect(dialog.attributes('aria-labelledby')).toBe('session-dialog-title')
      expect(dialog.attributes('aria-describedby')).toBe('session-dialog-message')
      expect(dialog.text()).toContain(title)
      expect(dialog.text()).toContain(detail)
      expect(wrapper.get('[data-testid="session-dialog-action"]').text()).toContain('Sign in')
      wrapper.unmount()
    }
  )

  it('renders the OAuth failure notice and alertdialog from the login route query', async () => {
    routeQuery.value = { error: 'oauth_failed' }
    const wrapper = await mountLoginView()
    await flushPromises()
    expect(wrapper.get('[data-testid="session-notice"]').text()).toContain('Single sign-on failed')
    expect(wrapper.get('[role="alertdialog"]').text()).toContain('Single sign-on failed')
    wrapper.unmount()
  })

  it('focuses the dialog action and dismisses to the sign-in form without retrying', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = 'revoked'
    const wrapper = await mountLoginView(document.body)
    await flushPromises()
    const action = wrapper.get('[data-testid="session-dialog-action"]')
    expect(document.activeElement).toBe(action.element)
    await action.trigger('click')
    await flushPromises()
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(false)
    const notice = wrapper.get('[data-testid="session-notice"]')
    expect(notice.attributes('role')).toBe('alert')
    expect(notice.text()).toContain('Session revoked')
    expect(document.activeElement?.id).toBe('email')
    wrapper.unmount()
  })

  it('dismisses the session dialog with Escape without retrying authentication', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = 'expired'
    const logoutSpy = vi.spyOn(store, 'logout')
    const wrapper = await mountLoginView(document.body)
    await flushPromises()
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(true)
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(false)
    expect(logoutSpy).not.toHaveBeenCalled()
    expect(document.activeElement?.id).toBe('email')
    wrapper.unmount()
  })

  it('focuses the first SSO button when dismissing an SSO-only dialog', async () => {
    authConfig.enableSso = true
    authConfig.requireSso = true
    const { default: apiClient } = await import('@/api/client')
    vi.spyOn(apiClient, 'get').mockResolvedValueOnce({
      data: [
        {
          id: 'p1',
          provider_type: 'oidc',
          display_name: 'Acme',
          login_url: 'https://idp.example.test/login',
        },
      ],
    } as never)
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = 'expired'
    const wrapper = await mountLoginView(document.body)
    await flushPromises()
    await wrapper.get('[data-testid="session-dialog-action"]').trigger('click')
    await flushPromises()
    const ssoButton = wrapper.findAll('button').find(b => b.text().includes('Continue with Acme'))
    expect(ssoButton).toBeTruthy()
    expect(document.activeElement).toBe(ssoButton!.element)
    wrapper.unmount()
  })

  it('focuses the heading when dismissing a dialog with no email or SSO control', async () => {
    authConfig.enableSso = false
    authConfig.requireSso = true
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.logoutReason = 'expired'
    const wrapper = await mountLoginView(document.body)
    await flushPromises()
    await wrapper.get('[data-testid="session-dialog-action"]').trigger('click')
    await flushPromises()
    expect(document.activeElement?.textContent).toContain('Sign in to RustChat')
    expect(document.activeElement?.getAttribute('tabindex')).toBe('-1')
    wrapper.unmount()
  })

  it('calls logoutAllDevices from the profile settings control', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.user = { id: 'user-1', username: 'alice', role: 'member' } as unknown as AuthUser
    const logoutSpy = vi.spyOn(store, 'logoutAllDevices').mockResolvedValue()
    const { default: ProfileTab } = await import('@/components/settings/profile/ProfileTab.vue')
    const wrapper = mount(ProfileTab, { global: { plugins: [pinia] } })
    const button = wrapper.get('[data-testid="logout-all-button"]')
    expect(button.text()).toContain('Log out of all devices')
    await button.trigger('click')
    await flushPromises()
    expect(logoutSpy).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })

  it('shows backend detail when logout-all fails with an HttpError', async () => {
    const { useAuthStore } = await import('./stores/authStore')
    const store = useAuthStore()
    store.user = { id: 'user-1', username: 'alice', role: 'member' } as unknown as AuthUser
    vi.spyOn(store, 'logoutAllDevices').mockRejectedValue(
      new HttpError(503, {
        error: { code: 'SERVICE_UNAVAILABLE', message: 'session management unavailable' },
      })
    )
    const { default: ProfileTab } = await import('@/components/settings/profile/ProfileTab.vue')
    const wrapper = mount(ProfileTab, { global: { plugins: [pinia] } })
    await wrapper.get('[data-testid="logout-all-button"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('session management unavailable')
    expect(wrapper.text()).not.toContain('HTTP 503')
    wrapper.unmount()
  })
})
