// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useCallsStore } from './callsStore'
import { useBreakpoints } from '../../../composables/useBreakpoints'

const mocks = vi.hoisted(() => ({
  handlers: {} as Record<string, (data: unknown) => void | Promise<void>>,
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), register: vi.fn() },
  authStore: { user: { id: 'user-1' } },
  callsApi: {
    getConfig: vi.fn(),
    getTurnCredentials: vi.fn(),
    getCalls: vi.fn(),
    getCallForChannel: vi.fn(),
    startCall: vi.fn(),
    joinCall: vi.fn(),
    leaveCall: vi.fn(),
    endCall: vi.fn(),
    mute: vi.fn(),
    unmute: vi.fn(),
    toggleScreenShare: vi.fn(),
    sendOffer: vi.fn(),
    sendIceCandidate: vi.fn(),
  },
}))

vi.mock('@/utils/log', () => ({
  log: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}))
vi.mock('../../../api/calls', () => ({ default: mocks.callsApi }))
vi.mock('../../../composables/useWebSocket', () => ({
  useWebSocket: () => ({
    onEvent: (event: string, callback: (data: unknown) => void | Promise<void>) => {
      mocks.handlers[event] = callback
    },
  }),
}))
vi.mock('../../../composables/useToast', () => ({ useToast: () => mocks.toast }))
vi.mock('../../auth/stores/authStore', () => ({ useAuthStore: () => mocks.authStore }))

class FakeTrack {
  kind = 'audio'
  enabled = true
  id = 'track-1'
  stop = vi.fn()
  constructor(kind = 'audio') {
    this.kind = kind
  }
}

class FakeStream {
  id = 'local-stream'
  constructor(public tracks: FakeTrack[] = [new FakeTrack()]) {}
  getTracks = () => this.tracks
  getAudioTracks = () => this.tracks.filter(track => track.kind === 'audio')
  getVideoTracks = () => this.tracks.filter(track => track.kind === 'video')
}

class FakePeerConnection {
  static instances: FakePeerConnection[] = []
  remoteDescription: unknown = null
  localDescription: unknown = null
  onicecandidate: ((event: unknown) => void) | null = null
  ontrack: ((event: unknown) => void) | null = null
  addIceCandidate = vi.fn(async () => {})
  addTrack = vi.fn(() => ({ replaceTrack: vi.fn(async () => {}) }))
  createOffer = vi.fn(async () => ({ type: 'offer', sdp: 'v=0\r\n' }))
  setLocalDescription = vi.fn(async (desc: unknown) => {
    this.localDescription = desc
  })
  setRemoteDescription = vi.fn(async (desc: unknown) => {
    this.remoteDescription = desc
  })
  close = vi.fn()
  getTransceivers = vi.fn(() => [])
  constructor() {
    FakePeerConnection.instances.push(this)
  }
}

function buildCallState(channelId = 'ch-1') {
  return {
    id: 'call-1',
    channel_id: channelId,
    start_at: Date.now(),
    owner_id: 'user-1',
    host_id: 'user-1',
    sessions: {
      'session-1': {
        session_id: 'session-1',
        user_id: 'user-1',
        unmuted: false,
        raised_hand: 0,
      },
    },
  } as any
}

function mockViewport(isDesktop: boolean) {
  vi.stubGlobal(
    'matchMedia',
    vi.fn().mockImplementation((query: string) => ({
      matches: isDesktop && query.includes('min-width: 1024px'),
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }))
  )
}

function setUpCall(pc = new FakePeerConnection(), extra: Record<string, unknown> = {}) {
  const store = useCallsStore()
  store.currentCall = {
    channelId: 'ch-1',
    call: buildCallState('ch-1'),
    mySessionId: 'session-1',
    peerConnection: pc as any,
    screenSender: null,
    localStream: null,
    screenStream: null,
    remoteStreams: new Map(),
    ...extra,
  } as any
  return { store, pc }
}

const signalHandler = () => mocks.handlers['custom_com.mattermost.calls_signal']!
const emitSignal = (signal: Record<string, unknown>, channel = 'ch-1') =>
  signalHandler()({ channel_id_raw: channel, signal })

let getUserMedia: ReturnType<typeof vi.fn>
let getDisplayMedia: ReturnType<typeof vi.fn>

beforeEach(() => {
  vi.unstubAllGlobals()
  setActivePinia(createPinia())
  Object.keys(mocks.handlers).forEach(key => delete mocks.handlers[key])
  vi.clearAllMocks()
  FakePeerConnection.instances = []
  getUserMedia = vi.fn(async () => new FakeStream())
  getDisplayMedia = vi.fn(async () => new FakeStream([new FakeTrack('video')]))
  Object.defineProperty(navigator, 'mediaDevices', {
    configurable: true,
    value: { getUserMedia, getDisplayMedia },
  })
  vi.stubGlobal('RTCPeerConnection', FakePeerConnection)
  vi.stubGlobal('RTCRtpSender', { getCapabilities: vi.fn(() => ({ codecs: [] })) })
  vi.stubGlobal(
    'RTCSessionDescription',
    class {
      type: string
      sdp: string
      constructor(init: { type: string; sdp: string }) {
        this.type = init.type
        this.sdp = init.sdp
      }
    }
  )
  mockViewport(true)
  mocks.callsApi.getConfig.mockResolvedValue({
    data: {
      ICEServersConfigs: [],
      NeedsTURNCredentials: false,
      EnableSimulcast: false,
      AllowScreenSharing: true,
    },
  })
  mocks.callsApi.getTurnCredentials.mockResolvedValue({ data: [] })
  mocks.callsApi.getCalls.mockResolvedValue({ data: [] })
  mocks.callsApi.getCallForChannel.mockImplementation(async (channelId: string) => ({
    data: { channel_id: channelId, enabled: true, call: buildCallState(channelId) },
  }))
  mocks.callsApi.startCall.mockResolvedValue({ data: { id: 'call-1' } })
  mocks.callsApi.joinCall.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.leaveCall.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.endCall.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.mute.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.unmute.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.toggleScreenShare.mockResolvedValue({ data: { status: 'OK' } })
  mocks.callsApi.sendOffer.mockResolvedValue({ data: { sdp: 'answer-sdp', type_: 'answer' } })
  mocks.callsApi.sendIceCandidate.mockResolvedValue({ data: { status: 'OK' } })
})

describe('callsStore failure state and retry', () => {
  it('records a start failure, retries it, and clears stale failures on leave/end', async () => {
    const store = useCallsStore()
    mocks.callsApi.startCall.mockRejectedValueOnce(new Error('Calls are disabled in this channel'))
    await expect(store.startCall('ch-1')).rejects.toThrow('Calls are disabled in this channel')
    expect(store.callFailure).toEqual({
      action: 'start',
      channelId: 'ch-1',
      reason: 'Calls are disabled in this channel',
    })
    expect(store.currentCall).toBeNull()
    expect(mocks.toast.error).toHaveBeenCalledWith(
      'Failed to start call',
      'Calls are disabled in this channel'
    )
    await store.retryCall()
    expect(mocks.callsApi.startCall).toHaveBeenCalledTimes(2)
    expect(store.callFailure).toBeNull()
    expect(store.currentCall?.channelId).toBe('ch-1')

    store.callFailure = { action: 'join', channelId: 'ch-1', reason: 'stale' }
    await store.leaveCall()
    expect(store.callFailure).toBeNull()
    expect(store.currentCall).toBeNull()
    expect(mocks.callsApi.leaveCall).toHaveBeenCalledWith('ch-1')

    await store.startCall('ch-1')
    store.callFailure = { action: 'start', channelId: 'ch-1', reason: 'stale' }
    await store.endCall()
    expect(store.callFailure).toBeNull()
    expect(store.currentCall).toBeNull()
  })

  it('records join and accept failures and retries with the same action', async () => {
    const store = useCallsStore()
    mocks.callsApi.joinCall.mockRejectedValueOnce(new Error('Channel not found'))
    await expect(store.joinCall('ch-1', 'accept')).rejects.toThrow('Channel not found')
    expect(store.callFailure).toEqual({
      action: 'accept',
      channelId: 'ch-1',
      reason: 'Channel not found',
    })
    expect(mocks.toast.error).toHaveBeenCalledWith('Failed to accept call', 'Channel not found')
    await store.retryCall()
    expect(mocks.callsApi.joinCall).toHaveBeenCalledTimes(2)
    expect(store.callFailure).toBeNull()
    expect(store.currentCall?.channelId).toBe('ch-1')
  })

  it('tears down after failed leave/end and reports the explicit reason', async () => {
    const store = useCallsStore()
    await store.startCall('ch-1')
    mocks.callsApi.leaveCall.mockRejectedValueOnce(new Error('Network down'))
    await store.leaveCall()
    expect(store.currentCall).toBeNull()
    expect(mocks.toast.error).toHaveBeenCalledWith('Failed to leave call', 'Network down')
    await store.startCall('ch-1')
    mocks.callsApi.endCall.mockRejectedValueOnce(new Error('Not host'))
    await store.endCall()
    expect(store.currentCall).toBeNull()
    expect(mocks.toast.error).toHaveBeenCalledWith('Failed to end call', 'Not host')
  })

  it('uses HttpError payload messages for start, join, accept, leave and end failures', async () => {
    const store = useCallsStore()
    const apiError = (message: string) => ({ status: 400, data: { message } })
    mocks.callsApi.startCall.mockRejectedValueOnce(apiError('Start denied'))
    await expect(store.startCall('ch-1')).rejects.toMatchObject({ status: 400 })
    expect(store.callFailure?.reason).toBe('Start denied')
    expect(mocks.toast.error).toHaveBeenLastCalledWith('Failed to start call', 'Start denied')

    mocks.callsApi.joinCall.mockRejectedValueOnce({
      status: 403,
      data: { error: { message: 'Join denied' } },
    })
    await expect(store.joinCall('ch-1', 'accept')).rejects.toMatchObject({ status: 403 })
    expect(store.callFailure).toEqual({
      action: 'accept',
      channelId: 'ch-1',
      reason: 'Join denied',
    })
    expect(mocks.toast.error).toHaveBeenLastCalledWith('Failed to accept call', 'Join denied')

    await store.startCall('ch-1')
    mocks.callsApi.leaveCall.mockRejectedValueOnce(apiError('Leave denied'))
    await store.leaveCall()
    expect(mocks.toast.error).toHaveBeenLastCalledWith('Failed to leave call', 'Leave denied')

    await store.startCall('ch-1')
    mocks.callsApi.endCall.mockRejectedValueOnce({
      status: 403,
      data: { error: { message: 'End denied' } },
    })
    await store.endCall()
    expect(mocks.toast.error).toHaveBeenLastCalledWith('Failed to end call', 'End denied')
  })

  it('propagates non-404 load failures instead of converting them to no-active-call', async () => {
    const store = useCallsStore()
    const loadError = { status: 500, data: { message: 'Backend down' } }
    mocks.callsApi.getCallForChannel.mockRejectedValueOnce(loadError)
    await expect(store.joinCall('ch-1')).rejects.toMatchObject({ status: 500 })
    expect(store.callFailure).toEqual({
      action: 'join',
      channelId: 'ch-1',
      reason: 'Backend down',
    })

    mocks.callsApi.getCallForChannel.mockRejectedValueOnce(loadError)
    await expect(store.startCall('ch-1')).rejects.toMatchObject({ status: 500 })
    expect(store.callFailure).toEqual({
      action: 'start',
      channelId: 'ch-1',
      reason: 'Backend down',
    })

    mocks.callsApi.getCallForChannel.mockRejectedValueOnce({ status: 404, data: {} })
    await expect(store.joinCall('ch-1')).rejects.toThrow('No active call in this channel')
  })

  it('cleans up the previous call when retry fails and keeps the updated failure', async () => {
    const store = useCallsStore()
    mocks.callsApi.joinCall.mockRejectedValueOnce(new Error('No active call'))
    await expect(store.joinCall('ch-1')).rejects.toThrow('No active call')
    const stalePc = new FakePeerConnection()
    setUpCall(stalePc)
    mocks.callsApi.joinCall.mockRejectedValueOnce(new Error('Still failing'))
    await expect(store.retryCall()).rejects.toThrow('Still failing')
    expect(stalePc.close).toHaveBeenCalled()
    expect(store.currentCall).toBeNull()
    expect(store.callFailure).toEqual({
      action: 'join',
      channelId: 'ch-1',
      reason: 'Still failing',
    })
    expect(mocks.callsApi.joinCall).toHaveBeenCalledTimes(2)
  })

  it('clears failure state explicitly', async () => {
    const store = useCallsStore()
    mocks.callsApi.startCall.mockRejectedValueOnce(new Error('Calls plugin not available'))
    await expect(store.startCall('ch-1')).rejects.toThrow('Calls plugin not available')
    expect(store.callFailure).not.toBeNull()
    store.clearCallFailure()
    expect(store.callFailure).toBeNull()
  })
})

describe('callsStore signaling event handling', () => {
  it('handles ice-candidate signals, ignores unrelated signals, and surfaces error signals', async () => {
    const pc = new FakePeerConnection()
    pc.remoteDescription = { type: 'answer' }
    const { store } = setUpCall(pc)
    expect(signalHandler()).toBeDefined()
    await emitSignal({
      type: 'ice-candidate',
      candidate: 'candidate:1',
      sdp_mid: '0',
      sdp_mline_index: 0,
    })
    expect(pc.addIceCandidate).toHaveBeenCalledWith({
      candidate: 'candidate:1',
      sdpMid: '0',
      sdpMLineIndex: 0,
    })
    pc.addIceCandidate.mockClear()
    await emitSignal({ type: 'ice-candidate', candidate: 'candidate:2' }, 'other-channel')
    await emitSignal({ type: 'answer', sdp: 'answer' })
    await emitSignal({ type: 'connection-state', state: 'ready' })
    expect(pc.addIceCandidate).not.toHaveBeenCalled()
    expect(store.callFailure).toBeNull()
    await emitSignal({ type: 'error', message: 'SFU unavailable' })
    expect(store.callFailure).toBeNull()
    expect(store.currentCall).not.toBeNull()
    expect(mocks.toast.error).toHaveBeenCalledWith('Call error', 'SFU unavailable')
  })

  it('queues ice candidates that arrive before the remote answer is applied', async () => {
    const store = useCallsStore()
    mocks.callsApi.sendOffer.mockImplementationOnce(async () => {
      await emitSignal({
        type: 'ice-candidate',
        candidate: 'candidate:queued',
        sdp_mid: '0',
        sdp_mline_index: 0,
      })
      return { data: { sdp: 'answer-sdp', type_: 'answer' } }
    })
    await store.startCall('ch-1')
    const pc = FakePeerConnection.instances.at(-1)!
    expect(pc.setRemoteDescription).toHaveBeenCalled()
    expect(pc.addIceCandidate).toHaveBeenCalledWith({
      candidate: 'candidate:queued',
      sdpMid: '0',
      sdpMLineIndex: 0,
    })
  })

  it('queues ice candidates during renegotiation until the new answer is applied', async () => {
    const store = useCallsStore()
    await store.startCall('ch-1')
    const pc = FakePeerConnection.instances.at(-1)!
    const order: string[] = []
    pc.setRemoteDescription = vi.fn(async (desc: unknown) => {
      order.push('remote')
      pc.remoteDescription = desc
    })
    pc.addIceCandidate = vi.fn(async () => {
      order.push('ice')
    })
    mocks.callsApi.sendOffer.mockImplementationOnce(async () => {
      await emitSignal({
        type: 'ice-candidate',
        candidate: 'candidate:renegotiate',
        sdp_mid: '0',
        sdp_mline_index: 0,
      })
      return { data: { sdp: 'answer-sdp', type_: 'answer' } }
    })
    await store.toggleScreenShare()
    expect(pc.addIceCandidate).toHaveBeenCalledWith({
      candidate: 'candidate:renegotiate',
      sdpMid: '0',
      sdpMLineIndex: 0,
    })
    expect(order).toEqual(['remote', 'ice'])
  })

  it('clears queued ice candidates when renegotiation fails or aborts', async () => {
    const store = useCallsStore()
    await store.startCall('ch-1')
    const pc = FakePeerConnection.instances.at(-1)!
    mocks.callsApi.sendOffer.mockImplementationOnce(async () => {
      await emitSignal({
        type: 'ice-candidate',
        candidate: 'candidate:stale',
        sdp_mid: '0',
        sdp_mline_index: 0,
      })
      throw new Error('Aborted')
    })
    await store.toggleScreenShare()
    expect(store.isScreenSharing).toBe(false)
    await emitSignal({
      type: 'ice-candidate',
      candidate: 'candidate:fresh',
      sdp_mid: '0',
      sdp_mline_index: 0,
    })
    expect(pc.addIceCandidate).toHaveBeenCalledTimes(1)
    expect(pc.addIceCandidate).toHaveBeenCalledWith({
      candidate: 'candidate:fresh',
      sdpMid: '0',
      sdpMLineIndex: 0,
    })
  })
})

describe('callsStore mobile screen-share gating', () => {
  it('never requests getDisplayMedia on mobile viewports', async () => {
    mockViewport(false)
    const { store } = setUpCall()
    await store.toggleScreenShare()
    expect(getDisplayMedia).not.toHaveBeenCalled()
    expect(mocks.callsApi.toggleScreenShare).not.toHaveBeenCalled()
    expect(store.isScreenSharing).toBe(false)
  })

  it('stops an existing screen share on mobile without requesting capture', async () => {
    mockViewport(false)
    const track = new FakeTrack('video')
    const replaceTrack = vi.fn(async () => {})
    const { store } = setUpCall(new FakePeerConnection(), {
      screenSender: { replaceTrack },
      screenStream: new FakeStream([track]),
    })
    store.isScreenSharing = true
    await store.toggleScreenShare()
    expect(getDisplayMedia).not.toHaveBeenCalled()
    expect(track.stop).toHaveBeenCalled()
    expect(replaceTrack).toHaveBeenCalledWith(null)
    expect(mocks.callsApi.toggleScreenShare).toHaveBeenCalledWith('ch-1')
    expect(mocks.callsApi.sendOffer).toHaveBeenCalled()
    expect(store.currentCall?.screenStream).toBeNull()
    expect(store.isScreenSharing).toBe(false)
  })

  it('keeps screen sharing available on desktop viewports', async () => {
    mockViewport(true)
    const { store } = setUpCall()
    await store.toggleScreenShare()
    expect(getDisplayMedia).toHaveBeenCalledTimes(1)
    expect(mocks.callsApi.toggleScreenShare).toHaveBeenCalledWith('ch-1')
    expect(store.isScreenSharing).toBe(true)
  })

  it('aligns mobile/tablet gating with the desktop breakpoint at fractional widths', () => {
    mockViewport(false)
    const { isDesktop, isMobileOrTablet } = useBreakpoints()
    expect(isDesktop.value).toBe(false)
    expect(isMobileOrTablet.value).toBe(true)
  })
})
