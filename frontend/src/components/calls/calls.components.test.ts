// @vitest-environment jsdom
import { reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const breakpointState = {
  isMobile: ref(false),
  isTablet: ref(false),
  isDesktop: ref(true),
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

const authStore = reactive({
  user: { id: 'user-1', username: 'alice' } as Record<string, any> | null,
})

const channelStore = reactive({
  channels: [{ id: 'ch-1', name: 'general' }] as Array<{ id: string; name: string }>,
  leaveChannel: vi.fn(),
  selectChannel: vi.fn(),
  clearChannels: vi.fn(),
})

const uiStore = reactive({
  rhsView: null as string | null,
  toggleRhs: vi.fn(),
  toggleLhs: vi.fn(),
})

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('@/features/calls', () => ({
  useCallsStore: () => callsStore,
}))
vi.mock('@/features/auth/stores/authStore', () => ({
  useAuthStore: () => authStore,
}))
vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => channelStore,
}))
vi.mock('@/features/ui/stores/uiStore', () => ({
  useUIStore: () => uiStore,
}))
vi.mock('@/composables/useBreakpoints', () => ({
  useBreakpoints: () => breakpointState,
}))

function buildCurrentCall() {
  return {
    channelId: 'ch-1',
    call: {
      id: 'call-1',
      channel_id: 'ch-1',
      start_at: Date.now(),
      owner_id: 'user-1',
      host_id: 'user-1',
      sessions: {},
      screen_sharing_session_id: 'session-1',
    },
    mySessionId: 'session-1',
    peerConnection: null,
    screenSender: null,
    localStream: null,
    screenStream: null,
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
  breakpointState.isTablet.value = false
  breakpointState.isDesktop.value = true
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
    expect(wrapper.find('[aria-label="Unmute"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="Leave call"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="Show participants"]').exists()).toBe(true)

    for (const selector of [
      '[aria-label="Unmute"]',
      '[aria-label="Raise hand"]',
      '[aria-label="Show participants"]',
      '[aria-label="More options"]',
      '[aria-label="Leave call"]',
    ]) {
      const button = wrapper.find(selector)
      expect(button.exists()).toBe(true)
      expect(button.classes()).toContain('min-h-11')
      expect(button.classes()).toContain('min-w-11')
    }

    await wrapper.find('[aria-label="Unmute"]').trigger('click')
    expect(callsStore.toggleMute).toHaveBeenCalledTimes(1)
    await wrapper.find('[aria-label="Leave call"]').trigger('click')
    expect(callsStore.leaveCall).toHaveBeenCalledTimes(1)
  })

  it('keeps screen share control available on desktop', async () => {
    breakpointState.isMobileOrTablet.value = false
    callsStore.currentCall = buildCurrentCall()
    callsStore.currentCallParticipants = [buildParticipant()]
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    const shareButton = wrapper.find('[aria-label="Share screen"]')
    expect(shareButton.exists()).toBe(true)
    await shareButton.trigger('click')
    expect(callsStore.toggleScreenShare).toHaveBeenCalledTimes(1)
  })

  it('shows explicit failure reason with retry and dismiss actions', async () => {
    callsStore.callFailure = {
      action: 'start',
      channelId: 'ch-1',
      reason: 'Calls are disabled in this channel',
    }
    const ActiveCall = (await import('./ActiveCall.vue')).default
    const wrapper = mount(ActiveCall)

    const alert = wrapper.find('[data-testid="call-failure"]')
    expect(alert.exists()).toBe(true)
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text()).toContain('Failed to start call')
    expect(alert.text()).toContain('Calls are disabled in this channel')

    const retry = wrapper.find('[aria-label="Retry call"]')
    expect(retry.classes()).toContain('min-h-11')
    await retry.trigger('click')
    expect(callsStore.retryCall).toHaveBeenCalledTimes(1)

    const dismiss = wrapper.find('[aria-label="Dismiss call error"]')
    expect(dismiss.classes()).toContain('min-h-11')
    await dismiss.trigger('click')
    expect(callsStore.clearCallFailure).toHaveBeenCalledTimes(1)
  })
})

describe('IncomingCallModal', () => {
  it('awaits join, has dialog semantics and accessible touch targets', async () => {
    callsStore.incomingCall = { channelId: 'ch-1', callerId: 'user-2' }
    const IncomingCallModal = (await import('./IncomingCallModal.vue')).default
    const wrapper = mount(IncomingCallModal)

    const dialog = wrapper.find('[role="dialog"]')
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
      callsStore.callFailure = {
        action: 'accept',
        channelId: 'ch-1',
        reason: 'No active call in this channel',
      }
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
    expect(error.text()).toContain('No active call in this channel')

    const retry = wrapper.find('[aria-label="Retry accepting call"]')
    expect(retry.exists()).toBe(true)
    expect(retry.classes()).toContain('min-h-11')

    callsStore.joinCall.mockResolvedValueOnce(undefined)
    await retry.trigger('click')
    await flushPromises()

    expect(callsStore.joinCall).toHaveBeenCalledTimes(2)
    expect(callsStore.setIncomingCall).toHaveBeenCalledWith(null)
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

  it('keeps the embedded iframe available on desktop', async () => {
    breakpointState.isMobileOrTablet.value = false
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
