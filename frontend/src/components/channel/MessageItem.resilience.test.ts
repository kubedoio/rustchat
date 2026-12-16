// @vitest-environment jsdom

import { reactive } from 'vue'
import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Message } from '@/features/messages/stores/messageStore'

const retryMessage = vi.fn(async () => {})
const messageStore = {
  pinMessage: vi.fn(),
  unpinMessage: vi.fn(),
  saveMessage: vi.fn(),
  unsaveMessage: vi.fn(),
  handleMessageUpdate: vi.fn(),
  handleReactionAdded: vi.fn(),
  handleReactionRemoved: vi.fn(),
  retryMessage,
}
const authStore = reactive({
  user: { id: 'u1', username: 'alice' } as { id: string; username: string } | null,
})
const unreadStore = { markAsUnreadFromPost: vi.fn() }
const uiStore = reactive({ density: 'comfortable', openVideoCall: vi.fn() })
const configStore = reactive({ siteConfig: { post_edit_time_limit_seconds: -1 } })

vi.mock('@/features/messages/stores/messageStore', () => ({ useMessageStore: () => messageStore }))
vi.mock('../../features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => ({ useUnreadStore: () => unreadStore }))
vi.mock('../../features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('../../features/config/stores/configStore', () => ({ useConfigStore: () => configStore }))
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
    expect(wrapper.find('[data-testid="message-status-failed"]').text()).toBe('Failed')

    await button.trigger('click')
    expect(retryMessage).toHaveBeenCalledTimes(1)
    expect(retryMessage).toHaveBeenCalledWith('client-1')
  })
})
