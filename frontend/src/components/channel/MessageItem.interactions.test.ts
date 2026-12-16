// @vitest-environment jsdom

import { reactive } from 'vue'
import type { Component } from 'vue'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Message } from '@/features/messages/stores/messageStore'

const authStore = reactive({
  user: { id: 'u1', username: 'alice' } as { id: string; username: string } | null,
})

const messageStore = {
  pinMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  unpinMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  saveMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  unsaveMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  handleMessageUpdate: vi.fn<(_: Record<string, unknown>) => void>(),
  handleReactionAdded: vi.fn<(_: Record<string, unknown>) => void>(),
  handleReactionRemoved: vi.fn<(_: Record<string, unknown>) => void>(),
}

const unreadStore = {
  markAsUnreadFromPost: vi.fn<(_: string) => Promise<void>>(),
}

const uiStore = reactive({
  density: 'comfortable' as string,
  openVideoCall: vi.fn<(_: string) => void>(),
})

const configStore = reactive({
  siteConfig: { post_edit_time_limit_seconds: -1 as number | null },
})

const postsApi = {
  delete: vi.fn<(_: string) => Promise<void>>(),
  update: vi.fn<(_: string, __: string) => Promise<{ data: Record<string, unknown> }>>(),
  addReaction: vi.fn<(_: string, __: string) => Promise<void>>(),
  removeReaction: vi.fn<(_: string, __: string) => Promise<void>>(),
}

const agentsApi = {
  getFeedbackSummary: vi.fn<(_: string) => Promise<Record<string, unknown>>>(),
  submitFeedback: vi.fn().mockResolvedValue(undefined),
  deleteFeedback: vi.fn().mockResolvedValue(undefined),
}

const log = {
  error: vi.fn(),
  warn: vi.fn(),
  info: vi.fn(),
  debug: vi.fn(),
}

vi.mock('@/features/messages/stores/messageStore', () => ({ useMessageStore: () => messageStore }))
vi.mock('../../features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/unreads/stores/unreadStore', () => ({ useUnreadStore: () => unreadStore }))
vi.mock('../../features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('../../features/config/stores/configStore', () => ({ useConfigStore: () => configStore }))
vi.mock('../../api/posts', () => ({ postsApi }))
vi.mock('../../api/agents', () => ({ agentsApi }))
vi.mock('@/utils/log', () => ({ log }))
vi.mock('../../composables/useMarkdownRenderer', () => ({
  useMarkdownRenderer: () => ({
    renderMarkdown: (content: string) => content,
  }),
}))

const FilePreviewStub: Component = {
  name: 'FilePreview',
  props: { file: { type: Object, required: true } },
  emits: ['preview'],
  template: `<div data-testid="file-preview">{{ file.name }}</div>`,
}

const ImageGalleryStub: Component = {
  name: 'ImageGallery',
  props: {
    images: { type: Array, required: true },
    initialIndex: { type: Number, required: true },
  },
  template: `<div data-testid="image-gallery">{{ images.length }}</div>`,
}

const FIXED_TS = '2026-01-15T10:30:00.000Z'

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: 'm1',
    channelId: 'ch1',
    userId: 'u2',
    username: 'bob',
    content: 'Hello world',
    timestamp: FIXED_TS,
    reactions: [],
    isPinned: false,
    isSaved: false,
    seq: 1,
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
        FilePreview: FilePreviewStub,
        ImageGallery: ImageGalleryStub,
        teleport: true,
      },
    },
  })
}

async function openMenu(wrapper: VueWrapper) {
  ;(wrapper.element.firstElementChild as HTMLElement).dispatchEvent(new MouseEvent('mouseenter'))
  await wrapper.find('button[title="More actions"]').trigger('click')
}

function findButton(wrapper: VueWrapper, label: string) {
  return wrapper.findAll('button').find(b => b.text() === label)
}

function findButtonByTitle(wrapper: VueWrapper, title: string) {
  return wrapper.findAll('button').find(b => b.attributes('title') === title)
}

describe('MessageItem interactions', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    authStore.user = { id: 'u1', username: 'alice' }
    configStore.siteConfig.post_edit_time_limit_seconds = -1
    postsApi.delete.mockResolvedValue(undefined)
    postsApi.update.mockResolvedValue({
      data: { id: 'm1', message: 'Updated content', edit_at: FIXED_TS },
    })
    postsApi.addReaction.mockResolvedValue(undefined)
    postsApi.removeReaction.mockResolvedValue(undefined)
    messageStore.pinMessage.mockResolvedValue(undefined)
    messageStore.unpinMessage.mockResolvedValue(undefined)
    messageStore.saveMessage.mockResolvedValue(undefined)
    messageStore.unsaveMessage.mockResolvedValue(undefined)
    unreadStore.markAsUnreadFromPost.mockResolvedValue(undefined)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('adds a reaction optimistically before the request resolves', async () => {
    const request = deferred<void>()
    postsApi.addReaction.mockReturnValue(request.promise)
    const wrapper = await mountMessage()

    ;(wrapper.element.firstElementChild as HTMLElement).dispatchEvent(new MouseEvent('mouseenter'))
    await findButtonByTitle(wrapper, 'React with 👍')!.trigger('click')

    expect(messageStore.handleReactionAdded).toHaveBeenCalledTimes(1)
    expect(messageStore.handleReactionAdded).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    expect(messageStore.handleReactionRemoved).not.toHaveBeenCalled()
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(false)

    request.resolve()
    await flushPromises()
    expect(messageStore.handleReactionRemoved).not.toHaveBeenCalled()
  })

  it('rolls back an optimistic reaction add and shows an error on failure', async () => {
    postsApi.addReaction.mockRejectedValue(new Error('network down'))
    const wrapper = await mountMessage()

    ;(wrapper.element.firstElementChild as HTMLElement).dispatchEvent(new MouseEvent('mouseenter'))
    await findButtonByTitle(wrapper, 'React with 👍')!.trigger('click')
    await flushPromises()

    expect(messageStore.handleReactionAdded).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    expect(messageStore.handleReactionRemoved).toHaveBeenCalledTimes(1)
    expect(messageStore.handleReactionRemoved).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    const alert = wrapper.find('[data-testid="reaction-error"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to add reaction')
    expect(log.error).toHaveBeenCalled()
  })

  it('removes a reaction optimistically before the request resolves', async () => {
    const request = deferred<void>()
    postsApi.removeReaction.mockReturnValue(request.promise)
    const wrapper = await mountMessage({
      reactions: [{ emoji: ':+1:', apiKey: '+1', count: 2, users: ['u1', 'u2'] }],
    })

    await wrapper.find('button.rounded-full').trigger('click')

    expect(messageStore.handleReactionRemoved).toHaveBeenCalledTimes(1)
    expect(messageStore.handleReactionRemoved).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    expect(messageStore.handleReactionAdded).not.toHaveBeenCalled()

    request.resolve()
    await flushPromises()
    expect(messageStore.handleReactionAdded).not.toHaveBeenCalled()
  })

  it('rolls back an optimistic reaction removal and shows an error on failure', async () => {
    postsApi.removeReaction.mockRejectedValue(new Error('network down'))
    const wrapper = await mountMessage({
      reactions: [{ emoji: ':+1:', apiKey: '+1', count: 2, users: ['u1', 'u2'] }],
    })

    await wrapper.find('button.rounded-full').trigger('click')
    await flushPromises()

    expect(messageStore.handleReactionRemoved).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    expect(messageStore.handleReactionAdded).toHaveBeenCalledTimes(1)
    expect(messageStore.handleReactionAdded).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    const alert = wrapper.find('[data-testid="reaction-error"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to remove reaction')
  })

  it('keeps the edit form open and retries after an update failure', async () => {
    postsApi.update.mockRejectedValueOnce(new Error('server error')).mockResolvedValueOnce({
      data: { id: 'm1', message: 'Updated content', edit_at: FIXED_TS },
    })
    const wrapper = await mountMessage({
      userId: 'u1',
      username: 'alice',
      content: 'Original content',
    })
    await openMenu(wrapper)
    await findButton(wrapper, 'Edit message')!.trigger('click')
    await wrapper.find('textarea').setValue('Updated content')
    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' })
    await flushPromises()

    expect(postsApi.update).toHaveBeenCalledTimes(1)
    expect(postsApi.update).toHaveBeenCalledWith('m1', 'Updated content')
    expect(wrapper.emitted('update')).toBeUndefined()
    expect(wrapper.find('textarea').exists()).toBe(true)
    expect((wrapper.find('textarea').element as HTMLTextAreaElement).value).toBe('Updated content')
    const alert = wrapper.find('[data-testid="edit-error"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to update message')

    await findButton(wrapper, 'Retry')!.trigger('click')
    await flushPromises()

    expect(postsApi.update).toHaveBeenCalledTimes(2)
    expect(messageStore.handleMessageUpdate).toHaveBeenCalledWith({
      id: 'm1',
      message: 'Updated content',
      edit_at: FIXED_TS,
    })
    expect(wrapper.emitted('update')).toEqual([['m1', 'Updated content']])
    expect(wrapper.find('textarea').exists()).toBe(false)
    expect(wrapper.find('[data-testid="edit-error"]').exists()).toBe(false)
  })

  it('shows delete failure feedback and retries without confirming again', async () => {
    const confirmMock = vi.fn(() => true)
    vi.stubGlobal('confirm', confirmMock)
    postsApi.delete
      .mockRejectedValueOnce(new Error('delete failed'))
      .mockResolvedValueOnce(undefined)
    const wrapper = await mountMessage({ userId: 'u1', username: 'alice' })
    await openMenu(wrapper)
    await findButton(wrapper, 'Delete message')!.trigger('click')
    await flushPromises()

    expect(confirmMock).toHaveBeenCalledTimes(1)
    expect(postsApi.delete).toHaveBeenCalledTimes(1)
    expect(wrapper.emitted('delete')).toBeUndefined()
    const alert = wrapper.find('[data-testid="delete-error"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to delete message')

    await findButton(wrapper, 'Retry')!.trigger('click')
    await flushPromises()

    expect(confirmMock).toHaveBeenCalledTimes(1)
    expect(postsApi.delete).toHaveBeenCalledTimes(2)
    expect(wrapper.emitted('delete')).toEqual([['m1']])
    expect(wrapper.find('[data-testid="delete-error"]').exists()).toBe(false)
  })
})
