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
import { useTeamStore } from '@/features/teams/stores/teamStore'
import { useMessageStore } from '@/features/messages/stores/messageStore'
import { usePreferencesStore } from './features/preferences/stores/preferencesStore'
import { channelsApi } from '@/api/channels'
import { postsApi } from '@/api/posts'
import { normalizeEntityId as normalizeId } from '@/utils/idCompat'
import * as dl from './features/notifications/notificationRuntime'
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
const teamStore = useTeamStore()
const messageStore = useMessageStore()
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

let pendingDeepLink: dl.NotificationTarget | null = null,
  applying: dl.NotificationTarget | null = null,
  permissionStatus: PermissionStatus | false | null = null
async function syncNotificationDevice() {
  if (!authStore.token || !authStore.isAuthenticated) return
  const preferences = preferencesStore.preferences
  if (!preferences) return void preferencesStore.fetchPreferences()
  const permission = typeof Notification === 'undefined' ? 'denied' : Notification.permission
  await dl.syncCurrentDevice({ token: authStore.token, preferences, permission })
}
async function applyPendingDeepLink() {
  const raw = pendingDeepLink
  const target = raw && dl.normalizeNotificationTarget(raw)
  if (!target || !authStore.isAuthenticated || applying === raw) return
  applying = raw
  const done = () => void (applying === raw && (applying = null))
  const retry = () => (done(), pendingDeepLink === raw && dl.storePendingTarget(target))
  const finish = () => (done(), (pendingDeepLink = null), dl.consumePendingTarget())
  const channel =
    channelStore.getChannelById(target.channelId) ??
    (await channelsApi.get(target.channelId).catch(() => null))?.data
  if (!channel) return retry()
  channelStore.addChannel(channel)
  if (!teamStore.teams.length) await teamStore.fetchTeams()
  if ((!teamStore.teams.length && teamStore.error) || pendingDeepLink !== raw) return retry()
  if (channel.team_id) teamStore.selectTeam(channel.team_id)
  channelStore.selectChannel(target.channelId)
  if (!target.postId) return finish()
  const postId = normalizeId(target.postId) ?? target.postId
  const msgs = () => messageStore.messagesByChannel[target.channelId]
  const ready = () => !messageStore.loading && !!msgs()
  for (let end = Date.now() + 10000; !ready() && Date.now() < end;)
    await new Promise(resolve => setTimeout(resolve, 50))
  if (!ready() || pendingDeepLink !== raw) return retry()
  const hasPost = msgs()?.some(m => normalizeId(m.id) === postId)
  if (!hasPost) {
    const post = (await postsApi.get(postId).catch(() => null))?.data
    if (pendingDeepLink !== raw || !post) return retry()
    const rootId = normalizeId(post.root_post_id ?? (post as { root_id?: string }).root_id)
    if (rootId) {
      const root = (await postsApi.get(rootId).catch(() => null))?.data
      if (pendingDeepLink !== raw || !root) return retry()
      messageStore.handleNewMessage(root)
      await messageStore.fetchThread(rootId)
      if (pendingDeepLink !== raw || messageStore.error) return retry()
      ui.openRhs('thread', rootId)
    } else messageStore.handleNewMessage(post)
  }
  if (pendingDeepLink !== raw || !(await dl.focusDeepLinkPost(postId))) return retry()
  finish()
}
function ingestDeepLinkTarget() {
  const fromRoute = dl.resolveNotificationTarget(route.fullPath)
  if (fromRoute) {
    if (!authStore.isAuthenticated)
      return ((pendingDeepLink = null), dl.storePendingTarget(fromRoute))
    const same =
      pendingDeepLink?.channelId === fromRoute.channelId &&
      pendingDeepLink?.postId === fromRoute.postId
    if (same) return void applyPendingDeepLink()
    dl.consumePendingTarget()
    pendingDeepLink = fromRoute
    void applyPendingDeepLink()
    return
  }
  const stored = dl.takePendingTarget(authStore.isAuthenticated)
  if (!stored) return
  pendingDeepLink = stored
  void applyPendingDeepLink()
}
watch(() => route.fullPath, ingestDeepLinkTarget, { immediate: true })
watch(
  [() => authStore.isAuthenticated, () => preferencesStore.preferences],
  ([isAuth]) => void (isAuth && (syncNotificationDevice(), ingestDeepLinkTarget())),
  { immediate: true }
)
watch(connectionStatus, status => status === 'connected' && void applyPendingDeepLink())
const onWindowFocus = () => void (applyPendingDeepLink(), syncNotificationDevice())
onMounted(async () => {
  if (toastManagerRef.value) {
    register(toastManagerRef.value)
  }
  window.addEventListener('focus', onWindowFocus)
  window.addEventListener(dl.PERMISSION_EVENT, syncNotificationDevice)
  void navigator.permissions
    ?.query({ name: 'notifications' })
    .then(status => {
      if (permissionStatus !== false) (permissionStatus = status).onchange = syncNotificationDevice
    })
    .catch(() => {})
  await configStore.fetchPublicConfig()
  configStore.initSync()
})
onUnmounted(() => {
  if (permissionStatus) permissionStatus.onchange = null
  permissionStatus = false
  window.removeEventListener('focus', onWindowFocus)
  window.removeEventListener(dl.PERMISSION_EVENT, syncNotificationDevice)
})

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
