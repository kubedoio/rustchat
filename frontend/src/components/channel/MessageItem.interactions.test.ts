// @vitest-environment jsdom

import { reactive } from 'vue'
import type { Component } from 'vue'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Message, MessageReaction } from '@/features/messages/stores/messageStore'
import { getPreferredEmojiName, getReactionEmojiKey } from '@/utils/emoji'

const authStore = reactive({
  user: { id: 'u1', username: 'alice' } as { id: string; username: string } | null,
})

let currentMessage: Message | null = null

const messageStore = {
  pinMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  unpinMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  saveMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  unsaveMessage: vi.fn<(_: string, __: string) => Promise<void>>(),
  handleMessageUpdate: vi.fn<(_: Record<string, unknown>) => void>(),
  handleReactionAdded: vi.fn((data: Record<string, unknown>) => {
    const message = currentMessage
    if (!message || data.post_id !== message.id) return
    const userId = String(data.user_id)
    const emojiName = String(data.emoji_name ?? '')
    const reactionKey = getReactionEmojiKey(emojiName)
    const apiKey = getPreferredEmojiName(emojiName)
    const existing = message.reactions.find(reaction => reaction.emoji === reactionKey)
    if (existing) {
      if (!existing.users.includes(userId)) existing.users.push(userId)
      existing.count = existing.users.length || existing.count + 1
      existing.apiKey = existing.apiKey || apiKey
    } else {
      message.reactions.push({ emoji: reactionKey, apiKey, count: 1, users: [userId] })
    }
  }),
  handleReactionRemoved: vi.fn((data: Record<string, unknown>) => {
    const message = currentMessage
    if (!message || data.post_id !== message.id) return
    const userId = String(data.user_id)
    const reactionKey = getReactionEmojiKey(String(data.emoji_name ?? ''))
    const index = message.reactions.findIndex(reaction => reaction.emoji === reactionKey)
    const reaction = message.reactions[index]
    if (!reaction) return
    const userIndex = reaction.users.indexOf(userId)
    if (userIndex !== -1) reaction.users.splice(userIndex, 1)
    reaction.count = reaction.users.length > 0 ? reaction.users.length : reaction.count - 1
    if (reaction.count <= 0) message.reactions.splice(index, 1)
  }),
  restoreReaction: vi.fn((postId, reactionKey, snapshot, priorIndex, actingUserId) => {
    const message = currentMessage
    if (!message || message.id !== postId) return
    const key = getReactionEmojiKey(reactionKey)
    const index = message.reactions.findIndex(r => getReactionEmojiKey(r.emoji) === key)
    const current = index >= 0 ? message.reactions[index] : undefined
    if (!current && !snapshot) return
    if (!snapshot) {
      const users = (current?.users || []).filter(user => user !== actingUserId)
      if (!users.length) message.reactions.splice(index, 1)
      else if (current) {
        current.users = users
        current.count = users.length
      }
      return
    }
    const priorUsers = snapshot.users || []
    const remote = (current?.users || []).filter(
      user => user !== actingUserId && !priorUsers.includes(user)
    )
    const merged = Array.from(new Set([...priorUsers, ...remote]))
    const buckets = [...message.reactions]
    if (index !== -1) buckets.splice(index, 1)
    buckets.splice(Math.min(Math.max(priorIndex, 0), buckets.length), 0, {
      ...snapshot,
      users: [...merged],
      count: merged.length || snapshot.count,
    })
    message.reactions = buckets
  }),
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
  const message = reactive(makeMessage(overrides))
  currentMessage = message
  const MessageItem = (await import('./MessageItem.vue')).default
  return mount(MessageItem, {
    props: { message },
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

function showActions(wrapper: VueWrapper) {
  ;(wrapper.element.firstElementChild as HTMLElement).dispatchEvent(new MouseEvent('mouseenter'))
}

async function openMenu(wrapper: VueWrapper) {
  showActions(wrapper)
  await wrapper.find('button[title="More actions"]').trigger('click')
}

function findButton(wrapper: VueWrapper, label: string) {
  return wrapper.findAll('button').find(button => button.text() === label)
}

function quickReaction(wrapper: VueWrapper, title = 'React with 👍') {
  return wrapper.findAll('button').find(button => button.attributes('title') === title)
}

function reactionPill(wrapper: VueWrapper, emoji = '👍') {
  return wrapper.findAll('button.rounded-full').find(button => button.text().includes(emoji))
}

async function clickQuickReaction(wrapper: VueWrapper, title = 'React with 👍') {
  showActions(wrapper)
  await quickReaction(wrapper, title)!.trigger('click')
}

describe('MessageItem interactions', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    currentMessage = null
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

  it('adds a reaction optimistically and ignores overlapping clicks while pending', async () => {
    const request = deferred<void>()
    postsApi.addReaction.mockReturnValue(request.promise)
    const wrapper = await mountMessage({
      reactions: [
        { emoji: '👍', apiKey: '+1', count: 1, users: ['u2'] },
        { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
      ],
    })
    showActions(wrapper)
    const button = quickReaction(wrapper)!
    const firstClick = button.trigger('click')
    const secondClick = button.trigger('click')
    await Promise.all([firstClick, secondClick])
    expect(postsApi.addReaction).toHaveBeenCalledTimes(1)
    expect(postsApi.addReaction).toHaveBeenCalledWith('m1', '+1')
    expect(currentMessage!.reactions).toEqual([
      { emoji: '👍', apiKey: '+1', count: 2, users: ['u2', 'u1'] },
      { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
    ])
    expect(reactionPill(wrapper)?.text()).toContain('2')
    expect(reactionPill(wrapper)?.classes()).toContain('bg-brand/10')
    expect(reactionPill(wrapper)?.attributes('disabled')).toBeDefined()
    expect(reactionPill(wrapper)?.attributes('aria-busy')).toBe('true')
    expect(button.attributes('disabled')).toBeDefined()
    expect(button.attributes('aria-busy')).toBe('true')
    request.resolve()
    await flushPromises()
    expect(button.attributes('disabled')).toBeUndefined()
    expect(button.attributes('aria-busy')).toBeUndefined()
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(false)
  })

  it('rolls back only the failing emoji while another pending toggle survives', async () => {
    const thumbsRequest = deferred<void>()
    const heartRequest = deferred<void>()
    postsApi.addReaction
      .mockReturnValueOnce(thumbsRequest.promise)
      .mockReturnValueOnce(heartRequest.promise)
    const wrapper = await mountMessage({
      reactions: [
        { emoji: '👍', apiKey: '+1', count: 1, users: ['u2'] },
        { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
      ],
    })
    showActions(wrapper)
    await quickReaction(wrapper, 'React with 👍')!.trigger('click')
    await quickReaction(wrapper, 'React with ❤️')!.trigger('click')
    thumbsRequest.reject(new Error('network down'))
    await flushPromises()
    expect(currentMessage!.reactions[0]).toMatchObject({ count: 1, users: ['u2'] })
    expect(currentMessage!.reactions[1]).toMatchObject({ count: 2, users: ['u2', 'u1'] })
    expect(reactionPill(wrapper, '❤️')?.classes()).toContain('bg-brand/10')
    heartRequest.resolve()
    await flushPromises()
    expect(currentMessage!.reactions[1]?.users).toEqual(['u2', 'u1'])
    expect(wrapper.find('[data-testid="reaction-error"]').text()).toContain(
      'Failed to add reaction'
    )
  })

  it('restores an only-me reaction on failure and clears the error on retry', async () => {
    const firstRemove = deferred<void>()
    const retryRemove = deferred<void>()
    postsApi.removeReaction
      .mockReturnValueOnce(firstRemove.promise)
      .mockReturnValueOnce(retryRemove.promise)
    const wrapper = await mountMessage({
      reactions: [
        { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
        { emoji: '👍', apiKey: '+1', count: 1, users: ['u1'] },
      ],
    })
    await reactionPill(wrapper)!.trigger('click')
    expect(reactionPill(wrapper)).toBeUndefined()
    expect(currentMessage!.reactions.map(reaction => reaction.emoji)).toEqual(['❤️'])
    expect(postsApi.removeReaction).toHaveBeenCalledWith('m1', '+1')
    firstRemove.reject(new Error('network down'))
    await flushPromises()
    expect(currentMessage!.reactions).toEqual([
      { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
      { emoji: '👍', apiKey: '+1', count: 1, users: ['u1'] },
    ])
    expect(reactionPill(wrapper)?.text()).toContain('1')
    expect(reactionPill(wrapper)?.classes()).toContain('bg-brand/10')
    const alert = wrapper.find('[data-testid="reaction-error"]')
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to remove reaction')
    await reactionPill(wrapper)!.trigger('click')
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(false)
    expect(reactionPill(wrapper)).toBeUndefined()
    retryRemove.resolve()
    await flushPromises()
    expect(postsApi.removeReaction).toHaveBeenCalledTimes(2)
  })

  it('restores multi-user order and missing apiKey fallback after a failed add', async () => {
    const request = deferred<void>()
    postsApi.addReaction.mockReturnValue(request.promise)
    const initialReactions = [
      { emoji: '❤️', apiKey: 'heart', count: 1, users: ['u2'] },
      { emoji: '👍', count: 2, users: ['u2', 'u3'] },
    ]
    const expectedReactions = initialReactions.map(reaction => ({
      ...reaction,
      users: [...reaction.users],
    }))
    const wrapper = await mountMessage({ reactions: initialReactions })
    await reactionPill(wrapper)!.trigger('click')
    expect(currentMessage!.reactions[1]).toEqual({
      emoji: '👍',
      apiKey: '+1',
      count: 3,
      users: ['u2', 'u3', 'u1'],
    })
    expect(postsApi.addReaction).toHaveBeenCalledWith('m1', '+1')
    expect(messageStore.handleReactionAdded).toHaveBeenCalledWith({
      post_id: 'm1',
      user_id: 'u1',
      emoji_name: '+1',
    })
    request.reject(new Error('network down'))
    await flushPromises()
    expect(currentMessage!.reactions).toEqual(expectedReactions)
    expect(reactionPill(wrapper)?.text()).toContain('2')
    expect(reactionPill(wrapper)?.classes()).not.toContain('bg-brand/10')
    expect(wrapper.find('[data-testid="reaction-error"]').text()).toContain(
      'Failed to add reaction'
    )
  })

  it('keeps edit open on failure and guards double submit and Escape while saving', async () => {
    const firstUpdate = deferred<{ data: Record<string, unknown> }>()
    const retryUpdate = deferred<{ data: Record<string, unknown> }>()
    postsApi.update
      .mockReturnValueOnce(firstUpdate.promise)
      .mockReturnValueOnce(retryUpdate.promise)
    const wrapper = await mountMessage({
      userId: 'u1',
      username: 'alice',
      content: 'Original content',
    })
    await openMenu(wrapper)
    await findButton(wrapper, 'Edit message')!.trigger('click')
    const textarea = wrapper.find('textarea')
    await textarea.setValue('Updated content')
    await textarea.trigger('keydown', { key: 'Enter' })
    await textarea.trigger('keydown', { key: 'Enter' })
    expect(postsApi.update).toHaveBeenCalledTimes(1)
    expect(wrapper.find('textarea').attributes('disabled')).toBeDefined()
    await textarea.trigger('keydown', { key: 'Escape' })
    expect(wrapper.find('textarea').exists()).toBe(true)
    expect((wrapper.find('textarea').element as HTMLTextAreaElement).value).toBe('Updated content')
    firstUpdate.reject(new Error('server error'))
    await flushPromises()
    expect(postsApi.update).toHaveBeenCalledWith('m1', 'Updated content')
    expect(wrapper.emitted('update')).toBeUndefined()
    const alert = wrapper.find('[data-testid="edit-error"]')
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to update message')
    const retry = wrapper.find('button[aria-label="Retry editing message"]')
    expect(retry.text()).toBe('Retry')
    await retry.trigger('click')
    expect(postsApi.update).toHaveBeenCalledTimes(2)
    expect(retry.attributes('disabled')).toBeDefined()
    expect(retry.text()).toBe('Retrying...')
    retryUpdate.resolve({ data: { id: 'm1', message: 'Updated content', edit_at: FIXED_TS } })
    await flushPromises()
    expect(wrapper.find('textarea').exists()).toBe(false)
    expect(wrapper.find('[data-testid="edit-error"]').exists()).toBe(false)
    expect(messageStore.handleMessageUpdate).toHaveBeenCalledWith({
      id: 'm1',
      message: 'Updated content',
      edit_at: FIXED_TS,
    })
    expect(wrapper.emitted('update')).toEqual([['m1', 'Updated content']])
  })

  it('guards duplicate delete, shows failure feedback, and retries without confirming again', async () => {
    const confirmMock = vi.fn(() => true)
    vi.stubGlobal('confirm', confirmMock)
    const firstDelete = deferred<void>()
    const retryDelete = deferred<void>()
    postsApi.delete
      .mockReturnValueOnce(firstDelete.promise)
      .mockReturnValueOnce(retryDelete.promise)
    const wrapper = await mountMessage({ userId: 'u1', username: 'alice' })
    await openMenu(wrapper)
    const deleteButton = findButton(wrapper, 'Delete message')!
    const firstClick = deleteButton.trigger('click')
    const secondClick = deleteButton.trigger('click')
    await Promise.all([firstClick, secondClick])
    expect(confirmMock).toHaveBeenCalledTimes(1)
    expect(postsApi.delete).toHaveBeenCalledTimes(1)
    firstDelete.reject(new Error('delete failed'))
    await flushPromises()
    const alert = wrapper.find('[data-testid="delete-error"]')
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to delete message')
    expect(wrapper.emitted('delete')).toBeUndefined()
    const retry = wrapper.find('button[aria-label="Retry deleting message"]')
    expect(retry.text()).toBe('Retry')
    await retry.trigger('click')
    expect(confirmMock).toHaveBeenCalledTimes(1)
    expect(postsApi.delete).toHaveBeenCalledTimes(2)
    expect(retry.attributes('disabled')).toBeDefined()
    expect(retry.text()).toBe('Retrying...')
    retryDelete.resolve()
    await flushPromises()
    expect(wrapper.emitted('delete')).toEqual([['m1']])
    expect(wrapper.find('[data-testid="delete-error"]').exists()).toBe(false)
  })

  it('clears stale delete and reaction errors when entering and cancelling edit', async () => {
    vi.stubGlobal(
      'confirm',
      vi.fn(() => true)
    )
    postsApi.addReaction.mockRejectedValue(new Error('network down'))
    postsApi.delete.mockRejectedValue(new Error('delete failed'))
    const wrapper = await mountMessage({ userId: 'u1', username: 'alice' })
    await clickQuickReaction(wrapper)
    await flushPromises()
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(true)
    await openMenu(wrapper)
    await findButton(wrapper, 'Delete message')!.trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="delete-error"]').exists()).toBe(true)
    await openMenu(wrapper)
    await findButton(wrapper, 'Edit message')!.trigger('click')
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="delete-error"]').exists()).toBe(false)
    await findButton(wrapper, 'Cancel')!.trigger('click')
    expect(wrapper.find('[data-testid="reaction-error"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="delete-error"]').exists()).toBe(false)
  })
})
