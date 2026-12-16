// @vitest-environment jsdom
import { reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const breakpointState = {
  isMobile: ref(false),
  isMobileOrTablet: ref(false),
}

const callsStore = reactive({
  currentCall: null as any,
  currentChannelCall: vi.fn<(channelId: string) => any>(),
  incomingCall: null as any,
  callFailure: null as any,
  isInCall: false,
  isExpanded: true,
  isMuted: true,
  isHandRaised: false,
  isScreenSharing: false,
  speakingParticipants: new Set<string>(),
  currentCallParticipants: [] as any[],
  startCall: vi.fn<(channelId: string) => Promise<void>>(),
  joinCall: vi.fn<(channelId: string, action?: string) => Promise<void>>(),
  retryCall: vi.fn<() => Promise<void>>(),
  clearCallFailure: vi.fn<() => void>(),
  leaveCall: vi.fn<() => Promise<void>>(),
  endCall: vi.fn<() => Promise<void>>(),
  toggleExpanded: vi.fn(),
  toggleMute: vi.fn(),
  toggleHand: vi.fn(),
  toggleScreenShare: vi.fn(),
  ring: vi.fn(),
  hostMute: vi.fn(),
  hostMuteOthers: vi.fn(),
  hostRemove: vi.fn(),
  setIncomingCall: vi.fn(),
})

const authStore = reactive({ user: { id: 'user-1', username: 'alice' } as any })

const channelStore = reactive({
  channels: [{ id: 'ch-1', name: 'general' }] as Array<{ id: string; name: string }>,
  leaveChannel: vi.fn(),
  selectChannel: vi.fn(),
  clearChannels: vi.fn(),
})

const uiStore = reactive({ rhsView: null as string | null, toggleRhs: vi.fn(), toggleLhs: vi.fn() })

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('@/features/calls', () => ({ useCallsStore: () => callsStore }))
vi.mock('@/features/auth/stores/authStore', () => ({ useAuthStore: () => authStore }))
vi.mock('@/features/channels/stores/channelStore', () => ({ useChannelStore: () => channelStore }))
vi.mock('@/features/ui/stores/uiStore', () => ({ useUIStore: () => uiStore }))
vi.mock('@/composables/useBreakpoints', () => ({ useBreakpoints: () => breakpointState }))

function buildCurrentCall() {
  return {
    channelId: 'ch-1',
    call: {
      start_at: Date.now(),
      owner_id: 'user-1',
      host_id: 'user-1',
      screen_sharing_session_id: 'session-1',
    },
    remoteStreams: new Map(),
  } as any
}

function buildParticipant() {
  return {
    session_id: 'session-1',
    user_id: 'user-1',
    user_id_raw: 'user-1',
    display_name: 'Alice',
    unmuted: false,
    raised_hand: 0,
  }
}

beforeEach(() => {
  vi.clearAllMocks()
  breakpointState.isMobile.value = false
  breakpointState.isMobileOrTablet.value = false
  callsStore.currentCall = null
  callsStore.currentCallParticipants = []
  callsStore.incomingCall = null
  callsStore.callFailure = null
  callsStore.isInCall = false
  callsStore.isExpanded = true
  callsStore.isMuted = true
  callsStore.isHandRaised = false
  callsStore.isScreenSharing = false
  callsStore.speakingParticipants = new Set()
  callsStore.startCall.mockResolvedValue(undefined)
  callsStore.joinCall.mockResolvedValue(undefined)
  callsStore.retryCall.mockResolvedValue(undefined)
  callsStore.leaveCall.mockResolvedValue(undefined)
  callsStore.setIncomingCall.mockImplementation((call: any) => (callsStore.incomingCall = call))
  callsStore.currentChannelCall.mockReturnValue(undefined)
  channelStore.channels = [{ id: 'ch-1', name: 'general' }]
  uiStore.rhsView = null
})

describe('ActiveCall mobile light-call gating', () => {
  it('hides screen share and video rendering on mobile while keeping audio controls', async () => {
    breakpointState.isMobileOrTablet.value = true
    callsStore.currentCall = buildCurrentCall()
    callsStore.currentCallParticipants = [buildParticipant()]
    callsStore.currentCall.remoteStreams.set('screen', {
      id: 'screen-session-1',
      getVideoTracks: () => [{ id: 'video-1' }],
      getTracks: () => [],
    })
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    expect(wrapper.find('[aria-label="Share screen"]').exists()).toBe(false)
    expect(wrapper.find('video').exists()).toBe(false)
    expect(wrapper.find('[title="Unmute"]').exists()).toBe(true)
    expect(wrapper.find('[title="Leave call"]').exists()).toBe(true)
    expect(wrapper.find('[title="Show participants"]').exists()).toBe(true)

    for (const selector of [
      '[title="Minimize"]',
      '[title="Unmute"]',
      '[title="Raise hand"]',
      '[title="Show participants"]',
      '[title="More options"]',
      '[title="Leave call"]',
    ]) {
      const button = wrapper.find(selector)
      expect(button.classes()).toEqual(expect.arrayContaining(['min-h-11', 'min-w-11']))
    }

    await wrapper.find('[title="Unmute"]').trigger('click')
    expect(callsStore.toggleMute).toHaveBeenCalledTimes(1)
    await wrapper.find('[title="Leave call"]').trigger('click')
    expect(callsStore.leaveCall).toHaveBeenCalledTimes(1)
  })

  it('keeps screen share control available on desktop', async () => {
    callsStore.currentCall = buildCurrentCall()
    callsStore.currentCallParticipants = [buildParticipant()]
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    const shareButton = wrapper.find('[title="Share screen"]')
    expect(shareButton.exists()).toBe(true)
    await shareButton.trigger('click')
    expect(callsStore.toggleScreenShare).toHaveBeenCalledTimes(1)
  })

  it('lets mobile stop an active screen share', async () => {
    breakpointState.isMobileOrTablet.value = true
    callsStore.currentCall = buildCurrentCall()
    callsStore.isScreenSharing = true
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    const stop = wrapper.find('[title="Stop sharing"]')
    expect(stop.exists()).toBe(true)
    expect(stop.attributes('aria-label')).toBe('Stop sharing')
    await stop.trigger('click')
    expect(callsStore.toggleScreenShare).toHaveBeenCalledTimes(1)
  })

  it('shows explicit failure reason with retry and dismiss actions', async () => {
    callsStore.callFailure = { action: 'start', channelId: 'ch-1', reason: 'Calls disabled' }
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    const alert = wrapper.find('[data-testid="call-failure"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to start call')
    expect(alert.text()).toContain('Calls disabled')

    const buttons = alert.findAll('button')
    const retry = buttons.find(button => button.text() === 'Retry')!
    expect(retry.classes()).toContain('min-h-11')
    await retry.trigger('click')
    expect(callsStore.retryCall).toHaveBeenCalledTimes(1)

    const dismiss = buttons.find(button => button.text() === 'Dismiss')!
    expect(dismiss.classes()).toContain('min-h-11')
    await dismiss.trigger('click')
    expect(callsStore.clearCallFailure).toHaveBeenCalledTimes(1)
  })

  it('swallows retry rejections after the store records the failure', async () => {
    callsStore.callFailure = { action: 'join', channelId: 'ch-1', reason: 'boom' }
    callsStore.retryCall.mockRejectedValueOnce(new Error('still failing'))
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    await wrapper.find('[data-testid="call-failure"] button').trigger('click')
    await flushPromises()

    expect(callsStore.retryCall).toHaveBeenCalledTimes(1)
    expect(wrapper.find('[data-testid="call-failure"]').exists()).toBe(true)
  })

  it('keeps host participant actions visible on touch and focusable', async () => {
    callsStore.currentCall = buildCurrentCall()
    const bob = { ...buildParticipant(), session_id: 'session-2', user_id: 'user-2' }
    callsStore.currentCallParticipants = [buildParticipant(), bob]
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    await wrapper.find('[title="Show participants"]').trigger('click')
    const actions = wrapper.find('[aria-label="Participant actions"]')
    expect(actions.exists()).toBe(true)
    for (const name of ['opacity-100', 'sm:opacity-0', 'focus:opacity-100', 'min-h-11', 'min-w-11'])
      expect(actions.classes()).toContain(name)
    await actions.trigger('click')
    const moderation = wrapper.find('.absolute.right-0')
    expect(moderation.classes()).toContain('[&_button]:min-h-11')
    expect(moderation.findAll('button').map(item => item.text())).toEqual(['Mute', 'Remove'])

    await wrapper.find('[title="More options"]').trigger('click')
    const overflow = wrapper.find('.absolute.bottom-full')
    expect(overflow.classes()).toContain('[&_button]:min-h-11')
    expect(overflow.findAll('button')).toHaveLength(3)
  })
})

describe('IncomingCallModal', () => {
  it('awaits join, has dialog semantics and accessible touch targets', async () => {
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const wrapper = mount(IncomingCallModal)

    const dialog = wrapper.find('[role="alertdialog"]')
    expect(dialog.exists()).toBe(true)
    expect(dialog.attributes('aria-modal')).toBe('true')
    expect(dialog.attributes('aria-labelledby')).toBe('incoming-call-title')
    expect(wrapper.find('#incoming-call-title').text()).toContain('Incoming Call')

    const accept = wrapper.find('[aria-label="Accept call"]')
    const decline = wrapper.find('[aria-label="Decline call"]')
    expect(accept.classes()).toContain('min-h-11')
    expect(decline.classes()).toContain('min-h-11')

    await accept.trigger('click')
    await flushPromises()

    expect(callsStore.joinCall).toHaveBeenCalledWith('ch-1', 'accept')
    expect(callsStore.setIncomingCall).toHaveBeenCalledWith(null)
  })

  it('keeps the dialog open with failure reason and retry when accept fails', async () => {
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    callsStore.joinCall.mockImplementationOnce(async () => {
      callsStore.callFailure = { action: 'accept', channelId: 'ch-1', reason: 'No active call' }
      throw new Error('No active call in this channel')
    })
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const wrapper = mount(IncomingCallModal)

    await wrapper.find('[aria-label="Accept call"]').trigger('click')
    await flushPromises()

    expect(callsStore.setIncomingCall).not.toHaveBeenCalled()
    const error = wrapper.find('[data-testid="incoming-call-error"]')
    expect(error.exists()).toBe(true)
    expect(error.attributes('role')).toBe('alert')
    expect(error.text()).toContain('No active call')

    const retry = wrapper.find('[aria-label="Retry accepting call"]')
    expect(retry.exists()).toBe(true)
    expect(retry.classes()).toContain('min-h-11')

    callsStore.joinCall.mockResolvedValueOnce(undefined)
    await retry.trigger('click')
    await flushPromises()

    expect(callsStore.joinCall).toHaveBeenCalledTimes(2)
    expect(callsStore.setIncomingCall).toHaveBeenCalledWith(null)
  })

  it('traps focus, handles document Escape, restores focus, and tracks joining focus', async () => {
    const trigger = document.createElement('button')
    document.body.appendChild(trigger)
    trigger.focus()
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const wrapper = mount(IncomingCallModal, { attachTo: document.body })
    await flushPromises()
    expect(document.activeElement).toBe(wrapper.find('[aria-label="Accept call"]').element)

    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    expect(document.activeElement).toBe(wrapper.find('[aria-label="Decline call"]').element)
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true }))
    expect(document.activeElement).toBe(wrapper.find('[aria-label="Accept call"]').element)

    callsStore.callFailure = { action: 'accept', channelId: 'ch-1', reason: 'failed' }
    await flushPromises()
    expect(document.activeElement).toBe(wrapper.find('[aria-label="Retry accepting call"]').element)

    callsStore.joinCall.mockImplementationOnce(() => new Promise<void>(() => undefined))
    await wrapper.find('[aria-label="Retry accepting call"]').trigger('click')
    await flushPromises()
    expect(document.activeElement).toBe(wrapper.find('[aria-label="Decline call"]').element)

    ;(document.activeElement as HTMLElement).blur()
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    expect(callsStore.clearCallFailure).toHaveBeenCalled()
    expect(callsStore.setIncomingCall).toHaveBeenCalledWith(null)
    await flushPromises()
    expect(document.activeElement).toBe(trigger)
    wrapper.unmount()
    trigger.remove()
  })

  it('invalidates a pending accept on decline and clears failures on unmount', async () => {
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    callsStore.currentCall = buildCurrentCall()
    let resolveJoin!: () => void
    callsStore.joinCall.mockImplementationOnce(
      () => new Promise<void>(resolve => (resolveJoin = resolve))
    )
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const wrapper = mount(IncomingCallModal)

    await wrapper.find('[aria-label="Accept call"]').trigger('click')
    expect(wrapper.find('[aria-label="Joining call"]').attributes('disabled')).toBeDefined()
    await wrapper.find('[aria-label="Decline call"]').trigger('click')
    expect(callsStore.setIncomingCall).toHaveBeenCalledWith(null)
    resolveJoin()
    await flushPromises()
    expect(callsStore.leaveCall).toHaveBeenCalledTimes(1)

    callsStore.currentCall = { ...buildCurrentCall(), channelId: 'other-channel' }
    let resolveOther!: () => void
    callsStore.incomingCall = { channelId: 'ch-2', callerId: 'user-2' }
    callsStore.joinCall.mockImplementationOnce(
      () => new Promise<void>(resolve => (resolveOther = resolve))
    )
    await wrapper.vm.$nextTick()
    await wrapper.find('[aria-label="Accept call"]').trigger('click')
    await wrapper.find('[aria-label="Decline call"]').trigger('click')
    resolveOther()
    await flushPromises()
    expect(callsStore.leaveCall).toHaveBeenCalledTimes(1)

    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-3' }
    await wrapper.vm.$nextTick()
    callsStore.callFailure = { action: 'accept', channelId: 'ch-1', reason: 'late failure' }
    wrapper.unmount()
    expect(callsStore.clearCallFailure).toHaveBeenCalled()
  })

  it('does not clear a newer accept failure when an older stale request rejects', async () => {
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    let rejectOld!: (error: Error) => void
    let rejectNew!: (error: Error) => void
    callsStore.joinCall
      .mockImplementationOnce(() => new Promise<void>((_, reject) => (rejectOld = reject)))
      .mockImplementationOnce(() => new Promise<void>((_, reject) => (rejectNew = reject)))
    const wrapper = mount(IncomingCallModal)
    await wrapper.find('[aria-label="Accept call"]').trigger('click')
    await wrapper.find('[aria-label="Decline call"]').trigger('click')
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    await wrapper.vm.$nextTick()
    await wrapper.find('[aria-label="Accept call"]').trigger('click')
    callsStore.callFailure = { action: 'accept', channelId: 'ch-1', reason: 'newer failure' }
    rejectNew(new Error('newer failure'))
    await flushPromises()
    callsStore.clearCallFailure.mockClear()
    rejectOld(new Error('old failure'))
    await flushPromises()
    expect(callsStore.clearCallFailure).not.toHaveBeenCalled()
    expect(callsStore.callFailure?.reason).toBe('newer failure')
    wrapper.unmount()
  })

  it('clears a late accept failure only for the matching channel', async () => {
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const acceptAndReject = async (failChannel: string) => {
      callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
      let rejectJoin!: (error: Error) => void
      callsStore.joinCall.mockImplementationOnce(
        () => new Promise<void>((_, reject) => (rejectJoin = reject))
      )
      const wrapper = mount(IncomingCallModal)
      await wrapper.find('[aria-label="Accept call"]').trigger('click')
      await wrapper.find('[aria-label="Decline call"]').trigger('click')
      callsStore.callFailure = { action: 'accept', channelId: failChannel, reason: 'late' }
      rejectJoin(new Error('late'))
      await flushPromises()
      return wrapper
    }
    const first = await acceptAndReject('other-channel')
    expect(callsStore.clearCallFailure).not.toHaveBeenCalled()
    first.unmount()
    callsStore.clearCallFailure.mockClear()
    const second = await acceptAndReject('ch-1')
    expect(callsStore.clearCallFailure).toHaveBeenCalled()
    second.unmount()
  })
})

describe('VideoCallModal mobile gating', () => {
  it('does not render the capture-enabled iframe on mobile', async () => {
    breakpointState.isMobileOrTablet.value = true
    const VideoCallModal = (await import('../modals/VideoCallModal.vue')).default
    const wrapper = mount(VideoCallModal, {
      props: { isOpen: true, url: 'https://meet.example.com/room' },
    })

    expect(wrapper.find('iframe').exists()).toBe(false)
    expect(wrapper.text()).toContain('Video calls are unavailable on mobile')
    const dialog = wrapper.find('[role="dialog"]')
    expect(dialog.exists()).toBe(true)
    expect(dialog.attributes('aria-labelledby')).toBe('video-call-title')
    const close = wrapper.find('[aria-label="Close video call"]')
    expect(close.classes()).toContain('min-h-11')
    expect(close.classes()).toContain('min-w-11')
    await close.trigger('click')
    expect(wrapper.emitted('close')).toHaveLength(1)
  })

  it('traps single-focusable Tab and closes on document Escape', async () => {
    breakpointState.isMobileOrTablet.value = true
    const trigger = document.createElement('button')
    document.body.appendChild(trigger)
    trigger.focus()
    const VideoCallModal = (await import('../modals/VideoCallModal.vue')).default
    const wrapper = mount(VideoCallModal, {
      props: { isOpen: true, url: null },
      attachTo: document.body,
    })
    await flushPromises()
    const close = wrapper.find('[aria-label="Close video call"]')
    expect(document.activeElement).toBe(close.element)
    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })
    document.activeElement!.dispatchEvent(tab)
    expect(tab.defaultPrevented).toBe(true)
    expect(document.activeElement).toBe(close.element)
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    expect(wrapper.emitted('close')).toHaveLength(1)
    await wrapper.setProps({ isOpen: false })
    await flushPromises()
    expect(document.activeElement).toBe(trigger)
    wrapper.unmount()
    trigger.remove()
  })

  it('keeps the embedded iframe available on desktop', async () => {
    const VideoCallModal = (await import('../modals/VideoCallModal.vue')).default
    const wrapper = mount(VideoCallModal, {
      props: { isOpen: true, url: 'https://meet.example.com/room' },
    })

    const iframe = wrapper.find('iframe')
    expect(iframe.exists()).toBe(true)
    expect(iframe.attributes('src')).toContain('meet.example.com/room')
  })
})

describe('ChannelHeader call controls on mobile', () => {
  it('keeps audio call controls accessible and catches failed call actions', async () => {
    breakpointState.isMobile.value = true
    callsStore.currentChannelCall.mockReturnValue(undefined)
    callsStore.startCall.mockRejectedValueOnce(new Error('Calls plugin not available'))
    const ChannelHeader = (await import('../channel/ChannelHeader.vue')).default
    const wrapper = mount(ChannelHeader, {
      props: { name: 'general', channelId: 'ch-1' },
    })

    expect(wrapper.find('[aria-label="Open channels"]').classes()).toEqual(
      expect.arrayContaining(['w-11', 'h-11'])
    )
    const callButton = wrapper.find('[aria-label="Start audio call"]')
    expect(callButton.exists()).toBe(true)
    expect(callButton.classes()).toContain('w-11')
    expect(callButton.classes()).toContain('h-11')
    expect(wrapper.find('[aria-label="Share screen"]').exists()).toBe(false)

    await callButton.trigger('click')
    await flushPromises()
    expect(callsStore.startCall).toHaveBeenCalledWith('ch-1')
  })
})
