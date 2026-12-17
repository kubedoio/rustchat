<script setup lang="ts">
import { ref, nextTick, onMounted, onUnmounted, watch, computed, defineAsyncComponent } from 'vue'
import { useRoute, useRouter } from 'vue-router'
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
import { normalizeEntityId } from '@/utils/idCompat'
import * as runtime from './features/notifications/notificationRuntime'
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
const router = useRouter()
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

let pending: runtime.NotificationTarget | null = null
let applying: runtime.NotificationTarget | null = null
let permStatus: PermissionStatus | false | null = null
const AUTH_ROUTE = /^\/(login|register|forgot|reset|set)(\/|-|$)/
const wait = (ms = 50) => new Promise(resolve => setTimeout(resolve, ms))
const sessionKey = () => `${authStore.token}|${route.fullPath}`
const syncDevice = async () => {
  const blocked = authStore.logoutReason || authStore.logoutAllInFlight || authStore.isLoggingOut
  if (!authStore.isAuthenticated || blocked) return
  const preferences = preferencesStore.preferences
  if (!preferences) return void preferencesStore.fetchPreferences()
  const permission = globalThis.Notification?.permission ?? 'denied'
  await runtime.syncCurrentDevice({ token: authStore.token, preferences, permission })
}
const cancelDeepLink = () => {
  pending = applying = null
  runtime.consumePendingTarget()
}
const startStoredTarget = () => {
  if (!authStore.isAuthenticated || pending || applying || AUTH_ROUTE.test(route.path)) return
  if ((pending = runtime.consumePendingTarget())) void applyDeepLink()
}
const applyDeepLink = async () => {
  const rawTarget = pending
  const target = rawTarget && runtime.normalizeNotificationTarget(rawTarget)
  if (!target || !authStore.isAuthenticated || applying === rawTarget) return
  const key = sessionKey()
  applying = rawTarget
  const active = () => pending === rawTarget && authStore.isAuthenticated && sessionKey() === key
  const retry = () => {
    if (applying === rawTarget) applying = null
    if (active()) runtime.storePendingTarget(target)
  }
  const waitFor = async (ready: () => boolean) => {
    for (const end = Date.now() + 10000; active() && !ready() && Date.now() < end;) await wait()
    return active() && ready()
  }
  const finish = async () => {
    cancelDeepLink()
    const { post, post_id, ...query } = route.query
    if (post || post_id) await router.replace({ path: route.path, query }).catch(() => {})
  }
  let channel = channelStore.getChannelById(target.channelId)
  if (!channel) channel = (await channelsApi.get(target.channelId).catch(() => null))?.data
  if (!channel || !active()) return retry()
  if (!teamStore.teams.length) await teamStore.fetchTeams()
  if (!active() || (!teamStore.teams.length && teamStore.error)) return retry()
  if (!(await waitFor(() => !channelStore.loading)) || !active()) return retry()
  if (channel.team_id) teamStore.selectTeam(channel.team_id)
  await nextTick()
  if (!(await waitFor(() => !channelStore.loading)) || !active()) return retry()
  channelStore.addChannel(channel)
  channelStore.selectChannel(target.channelId)
  if (!target.postId) return finish()
  const postId = normalizeEntityId(target.postId) ?? target.postId
  const messages = () => messageStore.messagesByChannel[target.channelId]
  if (!(await waitFor(() => !messageStore.loading && !!messages())) || !active()) return retry()
  if (!messages()?.some(message => normalizeEntityId(message.id) === postId)) {
    const post = (await postsApi.get(postId).catch(() => null))?.data
    if (!post || !active()) return retry()
    const rootId = normalizeEntityId(post.root_post_id ?? (post as { root_id?: string }).root_id)
    const root = rootId ? (await postsApi.get(rootId).catch(() => null))?.data : post
    if (!root || !active()) return retry()
    messageStore.handleNewMessage(root)
    messages()?.sort((first, second) => Date.parse(first.timestamp) - Date.parse(second.timestamp))
    if (rootId) {
      await messageStore.fetchThread(rootId)
      if (!active() || messageStore.error) return retry()
      ui.openRhs('thread', rootId)
    }
  }
  if (!active() || !(await runtime.focusDeepLinkPost(postId)) || !active()) return retry()
  return finish()
}
const ingestRoute = () => {
  const target = runtime.resolveNotificationTarget(route.fullPath)
  if (!authStore.isAuthenticated) {
    pending = null
    if (target) runtime.storePendingTarget(target)
    return
  }
  if (!target) return pending ? cancelDeepLink() : startStoredTarget()
  const selected = !target.postId && channelStore.currentChannelId === target.channelId
  if (!pending && !applying && selected) return void runtime.consumePendingTarget()
  if (pending?.channelId !== target.channelId || pending?.postId !== target.postId) {
    cancelDeepLink()
    pending = target
  }
  void applyDeepLink()
}
watch(() => route.fullPath, ingestRoute, { immediate: true })
const syncChannelRoute = (id: string | null, prev: string | null) => {
  if (prev && route.path === `/channels/${prev}`) void router.replace(id ? `/channels/${id}` : '/')
}
watch(() => channelStore.currentChannelId, syncChannelRoute)
const syncSources = () => [authStore.isAuthenticated, authStore.token, preferencesStore.preferences]
watch(syncSources, syncDevice, { immediate: true })
const onAuthChange = (isAuthenticated: boolean, wasAuthenticated?: boolean) =>
  isAuthenticated ? startStoredTarget() : wasAuthenticated && cancelDeepLink()
watch(() => authStore.isAuthenticated, onAuthChange, { immediate: true })
watch(connectionStatus, status => status === 'connected' && void applyDeepLink())
const onFocus = () => void Promise.all([applyDeepLink(), syncDevice()])
const onPermissionStatus = (status: PermissionStatus) => {
  if (permStatus === false) return
  permStatus = status
  status.onchange = syncDevice
}
onMounted(async () => {
  if (toastManagerRef.value) {
    register(toastManagerRef.value)
  }
  window.addEventListener('focus', onFocus)
  window.addEventListener(runtime.PERMISSION_EVENT, syncDevice)
  void navigator.permissions?.query({ name: 'notifications' }).then(onPermissionStatus, () => {})
  await configStore.fetchPublicConfig()
  configStore.initSync()
})

onUnmounted(() => {
  if (permStatus) permStatus.onchange = null
  permStatus = false
  window.removeEventListener('focus', onFocus)
  window.removeEventListener(runtime.PERMISSION_EVENT, syncDevice)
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
