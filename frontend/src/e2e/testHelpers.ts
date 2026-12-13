/**
 * E2E-only browser helpers.
 *
 * This module is loaded exclusively from `main.ts` behind
 * `import.meta.env.VITE_E2E === 'true'`. `scripts/e2e-live-stack.sh` sets that
 * flag for the Vite dev server used by Playwright; a normal `npm run build`
 * leaves it unset, so the module is dead-code eliminated and never installed on
 * `window`.
 *
 * The helpers intentionally drive the same composables/stores the application
 * uses at runtime. They do not fabricate component state: disconnect/reconnect
 * close and open the real WebSocket, and messages/unread counts either use the
 * real API or the real store methods that handle server events.
 */
import { useChannelStore } from '@/features/channels/stores/channelStore'
import { useUnreadStore } from '@/features/unreads/stores/unreadStore'
import {
  closeE2EWebSocket,
  prepareE2EReconnect,
  setE2EReconnectSuspended,
  useWebSocket,
} from '@/composables/useWebSocket'

interface SendMessageOptions {
  token: string
  apiBase: string
}

export interface RustChatE2EHelpers {
  /** Force the real socket closed while suppressing automatic reconnect. */
  disconnectWebSocket: () => void
  /** Clear the suspension and run the real connect path. */
  reconnectWebSocket: () => void
  /** The channel selected in the real channel store. */
  getCurrentChannelId: () => string | null
  /** Post a message through the real API as another signed-in user. */
  sendMessageAsOtherUser: (
    channelId: string,
    message: string,
    options: SendMessageOptions
  ) => Promise<{ id: string; channel_id: string; message: string }>
  /** Apply the same unread update the `unread_counts_updated` WS event applies. */
  deliverUnreadCounts: (channelId: string, count: number) => void
  /** Refresh unread state from the real `/unreads/overview` endpoint. */
  refreshUnreadCounts: () => Promise<void>
}

declare global {
  interface Window {
    __RUSTCHAT_E2E__?: RustChatE2EHelpers
  }
}

async function sendMessageAsOtherUser(
  channelId: string,
  message: string,
  options: SendMessageOptions
): Promise<{ id: string; channel_id: string; message: string }> {
  const response = await fetch(`${options.apiBase}/channels/${channelId}/posts`, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${options.token}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({ channel_id: channelId, message }),
  })

  if (!response.ok) {
    const body = await response.text().catch(() => '')
    throw new Error(`sendMessageAsOtherUser failed: HTTP ${response.status} ${body}`)
  }

  return (await response.json()) as { id: string; channel_id: string; message: string }
}

export function installE2ETestHelpers(): void {
  if (import.meta.env.VITE_E2E !== 'true') {
    return
  }

  if (window.__RUSTCHAT_E2E__) {
    return
  }

  const { connect } = useWebSocket()
  const channelStore = useChannelStore()
  const unreadStore = useUnreadStore()

  const helpers: RustChatE2EHelpers = Object.freeze({
    disconnectWebSocket() {
      setE2EReconnectSuspended(true)
      closeE2EWebSocket()
    },
    reconnectWebSocket() {
      setE2EReconnectSuspended(false)
      prepareE2EReconnect()
      connect()
    },
    getCurrentChannelId() {
      return channelStore.currentChannelId
    },
    sendMessageAsOtherUser,
    deliverUnreadCounts(channelId: string, count: number) {
      unreadStore.handleUnreadUpdate({
        channel_id: channelId,
        team_id: '',
        unread_count: count,
      })
    },
    async refreshUnreadCounts() {
      await unreadStore.fetchOverview()
    },
  })

  Object.defineProperty(window, '__RUSTCHAT_E2E__', {
    value: helpers,
    configurable: true,
    enumerable: false,
    writable: false,
  })
}
