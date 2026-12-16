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

let pending: dl.NotificationTarget | null = null,
  applying: dl.NotificationTarget | null = null,
  permStatus: PermissionStatus | false | null = null,
  epoch = 0,
  clearing = false,
  authed = false
const AUTH = /^\/(login|register|forgot|reset|set)(\/|-|$)/
const wait = (ms = 50) => new Promise(resolve => setTimeout(resolve, ms))
const skey = () => `${authStore.token}|${epoch}|${route.fullPath}`
const perm = () => globalThis.Notification?.permission ?? 'denied'
const sync = async () => {
  if (!authStore.token || !authStore.isAuthenticated) return
  const p = preferencesStore.preferences
  if (!p) return void preferencesStore.fetchPreferences()
  await dl.syncCurrentDevice({ token: authStore.token, preferences: p, permission: perm() })
}
const cancelDL = () => (epoch++, (pending = applying = null), dl.consumePendingTarget())
const startStored = () => {
  if (!authStore.isAuthenticated || pending || applying || AUTH.test(route.path)) return
  if ((pending = dl.takePendingTarget(true))) void applyDL()
}
const applyDL = async () => {
  const raw = pending,
    target = raw && dl.normalizeNotificationTarget(raw)
  if (!target || !authStore.isAuthenticated || applying === raw) return
  const key = skey()
  applying = raw
  const active = () => pending === raw && authStore.isAuthenticated && skey() === key
  const done = () => void (applying === raw && (applying = null))
  const retry = () => (done(), active() && dl.storePendingTarget(target))
  const until = async (ok: () => boolean) => {
    for (const end = Date.now() + 10000; active() && !ok() && Date.now() < end;) await wait()
    return active() && ok()
  }
  const addRoot = (post: Parameters<typeof messageStore.handleNewMessage>[0]) => {
    messageStore.handleNewMessage(post)
    messageStore.messagesByChannel[target.channelId]?.sort(
      (a, b) => Date.parse(a.timestamp) - Date.parse(b.timestamp)
    )
  }
  const finish = async () => {
    done()
    pending = null
    dl.consumePendingTarget()
    const { post, post_id, ...query } = route.query
    if (!post && !post_id) return
    clearing = true
    await router.replace({ path: route.path, query }).catch(() => {})
    await nextTick()
    clearing = false
  }
  let channel = channelStore.getChannelById(target.channelId)
  if (!channel) channel = (await channelsApi.get(target.channelId).catch(() => null))?.data
  if (!channel || !active()) return retry()
  channelStore.addChannel(channel)
  if (!teamStore.teams.length) await teamStore.fetchTeams()
  if (!active() || (!teamStore.teams.length && teamStore.error)) return retry()
  if (channel.team_id) teamStore.selectTeam(channel.team_id)
  await nextTick()
  if (!(await until(() => !channelStore.loading)) || !active()) return retry()
  channelStore.addChannel(channel)
  channelStore.selectChannel(target.channelId)
  if (!target.postId) return finish()
  const postId = normalizeId(target.postId) ?? target.postId
  const msgs = () => messageStore.messagesByChannel[target.channelId]
  if (!(await until(() => !messageStore.loading && !!msgs())) || !active()) return retry()
  if (!msgs()?.some(m => normalizeId(m.id) === postId)) {
    const post = (await postsApi.get(postId).catch(() => null))?.data
    if (!post || !active()) return retry()
    const rootId = normalizeId(post.root_post_id ?? (post as { root_id?: string }).root_id)
    if (!rootId) addRoot(post)
    else {
      const root = (await postsApi.get(rootId).catch(() => null))?.data
      if (!root || !active()) return retry()
      addRoot(root)
      await messageStore.fetchThread(rootId)
      if (!active() || messageStore.error) return retry()
      ui.openRhs('thread', rootId)
    }
  }
  if (!active() || !(await dl.focusDeepLinkPost(postId)) || !active()) return retry()
  return finish()
}
const ingestRoute = () => {
  const target = dl.resolveNotificationTarget(route.fullPath)
  if (!target) return authStore.isAuthenticated && (pending ? cancelDL() : startStored())
  if (!authStore.isAuthenticated) return void ((pending = null), dl.storePendingTarget(target))
  if (!pending) return void ((dl.consumePendingTarget(), (pending = target)), applyDL())
  const same = pending.channelId === target.channelId && pending.postId === target.postId
  return same ? applyDL() : cancelDL()
}
const routePath = () => route.fullPath
const onRoute = () => !clearing && ingestRoute()
watch(routePath, onRoute, { immediate: true })
const onPrefs = ([isAuth]: [boolean, unknown]) => void (isAuth && sync())
const syncSources = [() => authStore.isAuthenticated, () => preferencesStore.preferences] as const
watch(syncSources, onPrefs, { immediate: true })
const onAuth = (isAuth: boolean) =>
  isAuth ? ((authed = true), startStored()) : authed && ((authed = false), cancelDL())
watch(() => authStore.isAuthenticated, onAuth, { immediate: true })
watch(connectionStatus, status => status === 'connected' && void applyDL())
const onFocus = () => void (applyDL(), sync())
const onPerm = (s: PermissionStatus) => permStatus !== false && ((permStatus = s).onchange = sync)
onMounted(async () => {
  if (toastManagerRef.value) {
    register(toastManagerRef.value)
  }
  window.addEventListener('focus', onFocus)
  window.addEventListener(dl.PERMISSION_EVENT, sync)
  void navigator.permissions?.query({ name: 'notifications' }).then(onPerm, () => {})
  await configStore.fetchPublicConfig()
  configStore.initSync()
})
onUnmounted(() => {
  if (permStatus) permStatus.onchange = null
  permStatus = false
  window.removeEventListener('focus', onFocus)
  window.removeEventListener(dl.PERMISSION_EVENT, sync)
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
