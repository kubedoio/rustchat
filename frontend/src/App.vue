<script setup lang="ts">
import { ref, onMounted, onUnmounted, watch, computed, defineAsyncComponent } from 'vue'
import { useRoute } from 'vue-router'
import ToastManager from './components/ui/ToastManager.vue'
import ConnectionStatusBar from './components/ui/ConnectionStatusBar.vue'
import ConnectionLostModal from './components/ui/ConnectionLostModal.vue'
import SettingsModal from './components/settings/SettingsModal.vue'
import TermsAcceptanceModal from './components/modals/TermsAcceptanceModal.vue'
import { useToast } from './composables/useToast'
import { useWebSocket } from './composables/useWebSocket'
import { useSingleActiveTab } from './composables/useSingleActiveTab'
import { useUIStore } from './features/ui/stores/uiStore'
import { useAuthStore } from './features/auth/stores/authStore'
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { usePreferencesStore } from './features/preferences/stores/preferencesStore'
import * as notificationDeepLink from './features/notifications/deepLink'
import { syncCurrentDevice } from './features/notifications/deviceRegistration'
import { useUnreadStore } from '@/features/unreads/stores/unreadStore'
import ActiveCall from './components/calls/ActiveCall.vue'
import IncomingCallModal from './components/calls/IncomingCallModal.vue'
import { useConfigStore } from './features/config'

// Lazily loaded: the quick switcher pulls in the team/channel stores, which
// should not be part of the authenticated shell's initial payload.
const QuickSwitcherHost = defineAsyncComponent(
  () => import('./components/navigation/QuickSwitcherHost.vue')
)

const toastManagerRef = ref(null)
const { register } = useToast()
const ui = useUIStore()
const authStore = useAuthStore()
const channelStore = useChannelStore()
const preferencesStore = usePreferencesStore()
const unreadStore = useUnreadStore()
const configStore = useConfigStore()
const route = useRoute()
const { connect, disconnect, connectionStatus, nextRetryIn } = useWebSocket()
const singleTabEnabled = computed(() => authStore.isAuthenticated)
const { isActiveTab, takeOver } = useSingleActiveTab(singleTabEnabled)

const showTermsModal = computed(() => {
  // Only show terms modal for authenticated users outside of admin section
  return authStore.isAuthenticated && !route.path.startsWith('/admin')
})

// Connection action handlers
function handleRetryConnection() {
  // Force immediate reconnect attempt
  disconnect()
  setTimeout(() => connect(), 100)
}

function handleRefreshPage() {
  window.location.reload()
}

let pendingDeepLink: notificationDeepLink.NotificationTarget | null = null
function watchNotificationPermission() {
  if (!navigator.permissions?.query) return
  void navigator.permissions
    .query({ name: 'notifications' })
    .then(status => (status.onchange = () => void syncNotificationDevice()))
    .catch(() => {})
}
async function syncNotificationDevice() {
  if (!authStore.token || !preferencesStore.preferences) return
  const permission = typeof Notification === 'undefined' ? 'denied' : Notification.permission
  const prefs = preferencesStore.preferences
  await syncCurrentDevice({ token: authStore.token, preferences: prefs, permission })
}

async function applyPendingDeepLink() {
  const target = pendingDeepLink
  if (!target || !authStore.isAuthenticated || !channelStore.getChannelById(target.channelId))
    return
  pendingDeepLink = null
  channelStore.selectChannel(target.channelId)
  if (target.postId) await notificationDeepLink.focusDeepLinkPost(target.postId)
}

function ingestDeepLinkTarget() {
  const fromRoute = notificationDeepLink.resolveNotificationTarget(route.fullPath)
  const stored = notificationDeepLink.consumePendingTarget()
  const target = fromRoute ?? stored
  if (!target) return
  if (!authStore.isAuthenticated) {
    notificationDeepLink.storePendingTarget(target)
    return
  }
  const current = pendingDeepLink
  if (current?.channelId === target.channelId && current?.postId === target.postId) return
  pendingDeepLink = target
  void applyPendingDeepLink()
}

watch(() => route.fullPath, ingestDeepLinkTarget, { immediate: true })
watch(
  () => channelStore.channels.map(channel => channel.id).join(','),
  () => void applyPendingDeepLink(),
  { immediate: true }
)
watch(
  [() => authStore.isAuthenticated, () => preferencesStore.preferences],
  ([isAuthenticated]) => {
    if (isAuthenticated) void syncNotificationDevice()
  },
  { immediate: true }
)

onMounted(async () => {
  if (toastManagerRef.value) {
    register(toastManagerRef.value)
  }
  window.addEventListener('focus', syncNotificationDevice)
  watchNotificationPermission()
  await configStore.fetchPublicConfig()
  configStore.initSync()
})

onUnmounted(() => window.removeEventListener('focus', syncNotificationDevice))

// Connect realtime only when this tab is the active tab for the session.
watch(
  [() => authStore.isAuthenticated, isActiveTab],
  async ([isAuth, isActive]) => {
    if (isAuth && isActive) {
      connect()
      await unreadStore.fetchOverview()
    } else {
      disconnect()
    }
  },
  { immediate: true }
)
</script>

<template>
  <ToastManager ref="toastManagerRef" />

  <!-- Connection status banner (States 1 & 2) -->
  <ConnectionStatusBar
    v-if="
      authStore.isAuthenticated && connectionStatus !== 'connected' && connectionStatus !== 'failed'
    "
    :status="connectionStatus"
    :next-retry-in="nextRetryIn"
    @retry="handleRetryConnection"
  />

  <!-- Connection lost modal (State 3) -->
  <ConnectionLostModal
    v-if="authStore.isAuthenticated && connectionStatus === 'failed'"
    @reconnect="handleRetryConnection"
    @refresh="handleRefreshPage"
  />

  <QuickSwitcherHost v-if="authStore.isAuthenticated && isActiveTab" />
  <SettingsModal v-if="isActiveTab" :is-open="ui.isSettingsOpen" @close="ui.closeSettings()" />
  <ActiveCall v-if="isActiveTab" />
  <IncomingCallModal v-if="isActiveTab" />
  <TermsAcceptanceModal v-if="showTermsModal" />

  <!-- Main content with dimming when disconnected -->
  <div
    data-testid="main-content"
    :class="{
      'opacity-60': authStore.isAuthenticated && connectionStatus === 'disconnected',
      'opacity-80': authStore.isAuthenticated && connectionStatus === 'reconnecting',
    }"
    class="transition-opacity duration-500"
  >
    <router-view />
  </div>
  <div
    v-if="authStore.isAuthenticated && !isActiveTab"
    class="fixed inset-0 z-[120] flex items-center justify-center bg-bg-app/90 backdrop-blur-sm p-6"
  >
    <div
      class="w-full max-w-md rounded-r-2 border border-border-1 bg-bg-surface-1 p-6 text-center shadow-2"
    >
      <h2 class="text-lg font-semibold text-text-1">This tab is inactive</h2>
      <p class="mt-2 text-sm text-text-2">
        Another tab is currently active for messaging in this browser session.
      </p>
      <button
        class="mt-5 inline-flex items-center justify-center rounded-r-1 bg-brand px-4 py-2 text-sm font-medium text-brand-foreground transition-standard hover:bg-brand-hover"
        @click="takeOver"
      >
        Use this tab instead
      </button>
    </div>
  </div>
</template>
