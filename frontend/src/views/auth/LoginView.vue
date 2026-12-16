<script setup lang="ts">
import { ref, computed, onMounted, onBeforeUnmount, nextTick, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useAuthStore } from '../../features/auth/stores/authStore'
import AuthLayout from '../../layouts/AuthLayout.vue'
import BaseInput from '../../components/atomic/BaseInput.vue'
import BaseButton from '../../components/atomic/BaseButton.vue'
import api from '../../api/client'
import { useConfigStore } from '../../features/config/stores/configStore'
import type { SsoProviderInfo } from '../../api/admin'
import { getApiErrorMessage } from '@/core/errors/errorUtils'
import { normalizeSafeHttpUrl } from '../../utils/safeUrl'

const auth = useAuthStore()
const configStore = useConfigStore()
const route = useRoute()

const email = ref('')
const password = ref('')
const loading = ref(false)
const error = ref('')
const ssoProviders = ref<SsoProviderInfo[]>([])
const noticeDismissed = ref(false)
const dialogActionButton = ref<HTMLButtonElement | null>(null)
const ssoButtons = ref<HTMLButtonElement[]>([])
const loginHeading = ref<HTMLElement | null>(null)

// Computed properties for auth configuration
const enableSso = computed(() => configStore.config?.authentication?.enable_sso ?? false)
const requireSso = computed(() => configStore.config?.authentication?.require_sso ?? false)
const showSsoButtons = computed(() => enableSso.value && ssoProviders.value.length > 0)
const showPasswordLogin = computed(() => !requireSso.value)
const headingTitle = computed(() =>
  requireSso.value && showSsoButtons.value
    ? 'Sign in with SSO'
    : `Sign in to ${configStore.siteConfig.site_name}`
)

const SESSION_NOTICES: Record<string, readonly [string, string]> = {
  expired: ['Session expired', 'Your session has expired. Please sign in again.'],
  revoked: ['Session revoked', 'Your session was revoked. Please sign in again.'],
  deactivated: ['Account deactivated', 'This account has been deactivated. Contact your admin.'],
  token_changed: [
    'Session ended after a security change',
    'Your security settings changed. Please sign in again.',
  ],
  logout_all: ['Signed out everywhere', 'You were signed out on all devices. Sign in again.'],
  unauthorized: ['Session ended', 'Your session is no longer valid. Please sign in again.'],
}

const sessionNotice = computed(() => {
  if (route?.query?.error === 'oauth_failed') {
    return {
      title: 'Single sign-on failed',
      message: 'We could not complete single sign-on. Please try signing in again.',
    }
  }
  const entry = auth.logoutReason ? SESSION_NOTICES[auth.logoutReason] : undefined
  return entry ? { title: entry[0], message: entry[1] } : null
})

const showSessionDialog = computed(() => !!sessionNotice.value && !noticeDismissed.value)

function dismissSessionDialog() {
  noticeDismissed.value = true
  void nextTick(() => {
    const target = document.getElementById('email') ?? ssoButtons.value[0] ?? loginHeading.value
    target?.focus()
  })
}

function handleDialogKeydown(event: KeyboardEvent) {
  if (!showSessionDialog.value) return
  if (event.key === 'Tab') {
    event.preventDefault()
    dialogActionButton.value?.focus()
  } else if (event.key === 'Escape') {
    event.preventDefault()
    dismissSessionDialog()
  }
}

watch(sessionNotice, notice => {
  noticeDismissed.value = false
  if (notice) void nextTick(() => dialogActionButton.value?.focus())
})

onMounted(async () => {
  window.addEventListener?.('keydown', handleDialogKeydown)
  if (sessionNotice.value) void nextTick(() => dialogActionButton.value?.focus())

  // Load config first to check SSO settings
  await configStore.loadConfig()

  // Only fetch providers if SSO is enabled
  if (enableSso.value) {
    try {
      const response = await api.get<SsoProviderInfo[]>('/oauth2/providers')
      ssoProviders.value = response.data
    } catch {
      // SSO not configured, ignore
    }
  }
})

onBeforeUnmount(() => window.removeEventListener?.('keydown', handleDialogKeydown))

async function handleLogin() {
  loading.value = true
  error.value = ''
  try {
    await auth.login({ email: email.value, password: password.value })
    // Use full page reload to ensure all stores (Teams, Channels, etc.)
    // are initialized cleanly with the new auth state.
    window.location.href = '/'
  } catch (e: unknown) {
    error.value = getApiErrorMessage(e) || 'Failed to login'
  } finally {
    loading.value = false
  }
}

function loginWithSSO(provider: SsoProviderInfo) {
  const loginUrl = normalizeSafeHttpUrl(provider.login_url)
  if (!loginUrl) {
    error.value = 'Invalid SSO provider URL'
    return
  }

  // Detect mobile devices (iOS/Android)
  const isMobile = /iPhone|iPad|iPod|Android/i.test(navigator.userAgent)
  const url = new URL(loginUrl)
  url.searchParams.set('redirect_uri', '/')
  if (isMobile) {
    url.searchParams.set('mobile', 'true')
  }
  window.location.href = url.toString()
}

function getProviderIconLabel(providerType: string): string {
  const labels: Record<string, string> = {
    github: 'GH',
    google: 'G',
    oidc: 'ID',
    saml: 'SSO',
  }
  return labels[providerType] ?? 'ID'
}

function getProviderIconClass(providerType: string): string {
  const classes: Record<string, string> = {
    github: 'bg-gray-900 text-white',
    google: 'bg-white text-blue-600 border border-gray-300',
    oidc: 'bg-indigo-100 text-indigo-700',
    saml: 'bg-emerald-100 text-emerald-700',
  }
  return classes[providerType] ?? classes.oidc
}
</script>

<template>
  <AuthLayout>
    <template #title>
      <span ref="loginHeading" tabindex="-1" class="focus:outline-none">
        {{ headingTitle }}
      </span>
    </template>
    <template #subtitle>
      <span v-if="requireSso && showSsoButtons">
        SSO authentication is required for this server
      </span>
      <span v-else>
        Or
        <router-link to="/register" class="font-medium text-indigo-600 hover:text-indigo-500"
          >create a new account</router-link
        >
      </span>
    </template>

    <div
      v-if="sessionNotice"
      :role="showSessionDialog ? undefined : 'alert'"
      :aria-hidden="showSessionDialog ? 'true' : undefined"
      data-testid="session-notice"
      class="mb-5 rounded-md border border-amber-300 bg-amber-50 px-4 py-3 text-sm text-amber-900"
    >
      <p class="font-semibold">{{ sessionNotice.title }}</p>
      <p class="mt-1">{{ sessionNotice.message }}</p>
    </div>

    <div
      v-if="showSessionDialog && sessionNotice"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="session-dialog-title"
      aria-describedby="session-dialog-message"
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
    >
      <div class="w-full max-w-sm rounded-lg bg-white p-6 shadow-xl">
        <h2 id="session-dialog-title" class="text-lg font-semibold text-gray-900">
          {{ sessionNotice.title }}
        </h2>
        <p id="session-dialog-message" class="mt-2 text-sm text-gray-600">
          {{ sessionNotice.message }}
        </p>
        <div class="mt-5 flex justify-end">
          <button
            ref="dialogActionButton"
            type="button"
            data-testid="session-dialog-action"
            class="inline-flex min-h-11 min-w-11 items-center justify-center rounded-md bg-primary px-4 py-2 text-sm font-medium text-brand-foreground shadow-sm hover:bg-brand-hover focus:outline-none focus:ring-2 focus:ring-primary focus:ring-offset-2"
            @click="dismissSessionDialog"
          >
            Sign in again
          </button>
        </div>
      </div>
    </div>

    <!-- SSO Buttons -->
    <div v-if="showSsoButtons" class="mb-6">
      <div class="space-y-3">
        <button
          v-for="provider in ssoProviders"
          :key="provider.id"
          ref="ssoButtons"
          class="w-full flex items-center justify-center gap-3 px-4 py-2.5 border border-gray-300 rounded-lg hover:bg-gray-50 transition-colors text-gray-700 font-medium"
          @click="loginWithSSO(provider)"
        >
          <span
            class="flex h-6 w-6 shrink-0 items-center justify-center rounded text-[10px] font-semibold"
            :class="getProviderIconClass(provider.provider_type)"
            aria-hidden="true"
          >
            {{ getProviderIconLabel(provider.provider_type) }}
          </span>
          <span>Continue with {{ provider.display_name }}</span>
        </button>
      </div>

      <!-- Divider - only show if password login is also available -->
      <div v-if="showPasswordLogin" class="relative my-6">
        <div class="absolute inset-0 flex items-center">
          <div class="w-full border-t border-gray-300"></div>
        </div>
        <div class="relative flex justify-center text-sm leading-5">
          <span class="px-2 bg-white text-gray-500 font-medium">Or continue with email</span>
        </div>
      </div>
    </div>

    <!-- Password Login Form -->
    <form v-if="showPasswordLogin" class="space-y-6" @submit.prevent="handleLogin">
      <div
        v-if="error"
        class="bg-red-50 border border-red-200 text-red-600 px-4 py-3 rounded-md text-sm"
      >
        {{ error }}
      </div>

      <BaseInput
        id="email"
        v-model="email"
        type="email"
        label="Email address"
        required
        placeholder="you@example.com"
      />

      <BaseInput id="password" v-model="password" type="password" label="Password" required />

      <div class="flex items-center justify-between">
        <div class="flex items-center">
          <input
            id="remember-me"
            name="remember-me"
            type="checkbox"
            class="h-4 w-4 text-indigo-600 focus:ring-indigo-500 border-gray-300 rounded cursor-pointer"
          />
          <label for="remember-me" class="ml-2 block text-sm text-gray-900 cursor-pointer">
            Remember me
          </label>
        </div>

        <div class="text-sm">
          <router-link
            to="/forgot-password"
            class="font-medium text-indigo-600 hover:text-indigo-500"
          >
            Forgot your password?
          </router-link>
        </div>
      </div>

      <div class="pt-2">
        <BaseButton
          type="submit"
          block
          :loading="loading"
          class="py-3 text-base shadow-md hover:shadow-lg transition-all duration-200 ring-offset-2 hover:ring-2 hover:ring-indigo-500"
        >
          Sign in to your account
        </BaseButton>
      </div>
    </form>
  </AuthLayout>
</template>
