// @vitest-environment jsdom

import { reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Message } from '@/features/messages/stores/messageStore'

const retryMessage = vi.fn(async () => {})
const sendMessage = vi.fn()
const connectionStatus = ref<'connected' | 'reconnecting' | 'offline'>('connected')
const messageStore = {
  pinMessage: vi.fn(),
  unpinMessage: vi.fn(),
  saveMessage: vi.fn(),
  unsaveMessage: vi.fn(),
  handleMessageUpdate: vi.fn(),
  handleReactionAdded: vi.fn(),
  handleReactionRemoved: vi.fn(),
  retryMessage,
  fetchThread: vi.fn(async () => {}),
  messagesByChannel: {} as Record<string, Message[]>,
  repliesByThread: {} as Record<string, Message[]>,
}
const authStore = reactive({
  user: { id: 'u1', username: 'alice' } as { id: string; username: string } | null,
})
const unreadStore = { markAsUnreadFromPost: vi.fn() }
const uiStore = reactive({
  density: 'comfortable',
  openVideoCall: vi.fn(),
  rhsContextId: 'root-1' as string | null,
  rhsView: 'thread',
})
const configStore = reactive({ siteConfig: { post_edit_time_limit_seconds: -1 } })
const channelStore = reactive({
  currentChannelId: 'ch1' as string | null,
  currentChannel: { name: 'general', display_name: 'General' },
})
const teamStore = { currentTeamId: null as string | null }
const threadStore = reactive({
  parentPostId: 'root-1' as string | null,
  parentPost: {
    id: 'root-1',
    channel_id: 'ch1',
    user_id: 'u1',
    username: 'alice',
    message: 'root message',
    created_at: '2026-01-15T10:30:00.000Z',
    updated_at: '2026-01-15T10:30:00.000Z',
    is_pinned: false,
    seq: 1,
  },
  replies: [] as Record<string, unknown>[],
  participants: [] as { id: string; username?: string }[],
  isLoading: false,
  isSending: false,
  error: null as string | null,
  replyError: null as string | null,
  followError: null as string | null,
  detailError: null as string | null,
  isFollowing: false,
  isUpdatingFollow: false,
  hasMore: false,
  draft: '',
  openThread: vi.fn(),
  closeThread: vi.fn(),
  setDraft: vi.fn(),
  sendReply: vi.fn(),
  setFollow: vi.fn(),
  loadMoreReplies: vi.fn(),
  onNewReply: vi.fn(),
  onPostDeleted: vi.fn(),
})
const preferencesStore = reactive({
  preferences: { send_on_ctrl_enter: false, enable_post_formatting: false },
  fetchPreferences: vi.fn(),
})
const callsStore = reactive({ isInCall: false, toggleExpanded: vi.fn() })
const toast = { success: vi.fn(), error: vi.fn(), info: vi.fn(), register: vi.fn() }

vi.mock('@vueuse/core', async () => {
  const { ref: vueRef } = await import('vue')
  return { useStorage: (_key: string, value: unknown) => vueRef(value) }
})
vi.mock('@/features/messages/stores/messageStore', () => ({
  useMessageStore: () => messageStore,
  postToMessage: (post: Record<string, any>) => ({
    id: post.id,
    channelId: post.channel_id,
    userId: post.user_id,
    username: post.username || 'alice',
    content: post.message,
    timestamp: post.created_at,
    reactions: [],
    isPinned: Boolean(post.is_pinned),
    isSaved: Boolean(post.is_saved),
    status: 'delivered',
    clientMsgId: post.client_msg_id,
    seq: post.seq ?? 0,
  }),
}))
vi.mock('@/features/messages/stores/threadStore', () => ({
  useThreadStore: () => threadStore,
}))
vi.mock('../../features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => ({ useUnreadStore: () => unreadStore }))
vi.mock('../../features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('../../features/config/stores/configStore', () => ({ useConfigStore: () => configStore }))
vi.mock('@/features/teams/stores/teamStore', () => ({ useTeamStore: () => teamStore }))
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => channelStore,
}))
vi.mock('../../features/preferences/stores/preferencesStore', () => ({
  usePreferencesStore: () => preferencesStore,
}))
vi.mock('@/features/calls', () => ({ useCallsStore: () => callsStore }))
vi.mock('../../api/posts', () => ({
  postsApi: {
    delete: vi.fn(),
    update: vi.fn(),
    addReaction: vi.fn(),
    removeReaction: vi.fn(),
  },
}))
vi.mock('../../api/agents', () => ({
  agentsApi: {
    getFeedbackSummary: vi.fn(),
    submitFeedback: vi.fn(),
    deleteFeedback: vi.fn(),
  },
}))
vi.mock('../../api/threads', () => ({ threadsApi: { markAsRead: vi.fn() } }))
vi.mock('../../composables/useWebSocket', () => ({
  useWebSocket: () => ({
    connectionStatus,
    sendMessage,
    onEvent: vi.fn(),
    offEvent: vi.fn(),
  }),
}))
vi.mock('../../composables/useToast', () => ({ useToast: () => toast }))
vi.mock('../../composables/useComposerDraft', () => ({
  useComposerDraft: () => ({
    loadDraft: () => '',
    saveDraft: vi.fn(),
    clearDraft: vi.fn(),
  }),
}))
vi.mock('../../composables/useComposerKeyboard', () => ({
  useComposerKeyboard: () => ({
    handleKeydown: vi.fn(),
    handleGlobalKeydown: vi.fn(),
    applyFormat: vi.fn(),
  }),
}))
vi.mock('../../composables/useComposerSend', () => ({
  useComposerSend: () => ({ handleSend: vi.fn() }),
}))
vi.mock('../../composables/useCodeFormatting', () => ({
  useCodeFormatting: () => ({ formatInlineCode: vi.fn(), formatCodeBlock: vi.fn() }),
}))
vi.mock('../../composables/useMarkdownRenderer', () => ({
  useMarkdownRenderer: () => ({ renderMarkdown: (content: string) => content }),
}))

function makeMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: 'client-1',
    clientMsgId: 'client-1',
    channelId: 'ch1',
    userId: 'u1',
    username: 'alice',
    content: 'queued message',
    timestamp: '2026-01-15T10:30:00.000Z',
    reactions: [],
    isPinned: false,
    isSaved: false,
    seq: 0,
    status: 'queued',
    ...overrides,
  }
}

async function mountMessage(overrides: Partial<Message> = {}) {
  const MessageItem = (await import('./MessageItem.vue')).default
  return mount(MessageItem, {
    props: { message: makeMessage(overrides) },
    global: {
      stubs: {
        RcAvatar: true,
        EmojiPicker: true,
        FilePreview: true,
        ImageGallery: true,
        teleport: true,
      },
    },
  })
}

async function mountThread() {
  messageStore.messagesByChannel = {
    ch1: [makeMessage({ id: 'root-1', status: 'delivered', content: 'root message' })],
  }
  messageStore.repliesByThread = {
    'root-1': [
      makeMessage({
        id: 'reply-queued',
        clientMsgId: 'reply-queued',
        rootId: 'root-1',
        status: 'queued',
      }),
      makeMessage({
        id: 'reply-failed',
        clientMsgId: 'reply-failed',
        rootId: 'root-1',
        status: 'failed',
      }),
    ],
  }
  const ThreadPanel = (await import('./ThreadPanel.vue')).default
  const wrapper = mount(ThreadPanel, {
    global: {
      stubs: { RcAvatar: true, FilePreview: true, ImageGallery: true, teleport: true },
    },
  })
  await flushPromises()
  return wrapper
}

async function mountComposer() {
  const MessageComposer = (await import('../composer/MessageComposer.vue')).default
  return mount(MessageComposer, {
    global: {
      stubs: {
        ComposerFileUpload: {
          template: '<div><slot name="toolbar" /><slot /><slot name="bottom" /></div>',
        },
        ComposerAutocomplete: {
          template: '<div />',
          methods: {
            onInput() {},
            reset() {},
            openCommandMenu() {
              return undefined
            },
          },
        },
        ComposerToolbar: true,
        MarkdownPreview: true,
        ComposerActions: {
          props: [
            'canSend',
            'sendDisabledReason',
            'sendShortcutLabel',
            'showToolbar',
            'formattingAllowed',
            'isInCall',
          ],
          template:
            '<div data-testid="composer-actions" :data-can-send="String(canSend)" :data-reason="sendDisabledReason">{{ canSend }}|{{ sendDisabledReason }}</div>',
        },
      },
    },
  })
}

describe('MessageItem send resilience', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('shows a queued indicator for offline queued messages', async () => {
    const wrapper = await mountMessage({ status: 'queued' })
    expect(wrapper.find('[data-testid="message-status-queued"]').text()).toBe('Queued')
    expect(wrapper.find('[data-testid="message-retry-button"]').exists()).toBe(false)
  })

  it('retries a failed message with its original client_msg_id', async () => {
    const wrapper = await mountMessage({ status: 'failed' })
    const button = wrapper.find('[data-testid="message-retry-button"]')
    expect(button.exists()).toBe(true)
    expect(button.attributes('aria-label')).toBe('Retry sending message')
    expect(button.classes()).toEqual(expect.arrayContaining(['min-h-11', 'min-w-11']))
    expect(wrapper.find('[data-testid="message-status-failed"]').text()).toBe('Failed')

    await button.trigger('click')
    expect(retryMessage).toHaveBeenCalledTimes(1)
    expect(retryMessage).toHaveBeenCalledWith('client-1')
  })
})

describe('ThreadPanel reply delivery state', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    uiStore.rhsContextId = 'root-1'
    uiStore.rhsView = 'thread'
  })

  it('shows queued and failed indicators and an accessible retry action', async () => {
    const wrapper = await mountThread()
    await flushPromises()
    expect(wrapper.find('[data-testid="thread-reply-status-queued"]').text()).toBe('Queued')
    expect(wrapper.find('[data-testid="thread-reply-status-failed"]').text()).toBe('Failed')

    const button = wrapper.find('[data-testid="thread-reply-retry-button"]')
    expect(button.attributes('aria-label')).toBe('Retry sending reply')
    expect(button.classes()).toEqual(expect.arrayContaining(['min-h-11', 'min-w-11']))
    await button.trigger('click')
    expect(retryMessage).toHaveBeenCalledWith('reply-failed')
  })
})

describe('MessageComposer offline queueing', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    connectionStatus.value = 'connected'
  })

  it('allows sending while offline but keeps reconnecting disabled', async () => {
    const wrapper = await mountComposer()
    await wrapper.find('[data-testid="message-input"]').setValue('hello offline')
    const actions = wrapper.find('[data-testid="composer-actions"]')
    expect(actions.attributes('data-can-send')).toBe('true')

    connectionStatus.value = 'reconnecting'
    await flushPromises()
    expect(actions.attributes('data-can-send')).toBe('false')
    expect(actions.attributes('data-reason')).toBe('Reconnecting...')

    connectionStatus.value = 'offline'
    await flushPromises()
    expect(actions.attributes('data-can-send')).toBe('true')
    expect(actions.attributes('data-reason')).toBe('')

    await wrapper.find('[data-testid="message-input"]').setValue('')
    expect(actions.attributes('data-can-send')).toBe('false')
    expect(actions.attributes('data-reason')).toBe('Type a message')
  })
})

describe('ConnectionStatusBar offline banner', () => {
  it('renders offline status without retry button', async () => {
    const ConnectionStatusBar = (await import('../ui/ConnectionStatusBar.vue')).default
    const wrapper = mount(ConnectionStatusBar, {
      props: { status: 'offline', nextRetryIn: 0 },
    })
    expect(wrapper.text()).toContain(
      'You are offline. Messages will be queued until you reconnect.'
    )
    expect(wrapper.find('button').exists()).toBe(false)
  })
})
