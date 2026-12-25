// @vitest-environment jsdom

import { computed, nextTick, reactive, ref } from 'vue'
import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import RightSidebar from './RightSidebar.vue'
import AppShell from './AppShell.vue'

const isMobile = ref(false)
const isTablet = ref(false)

const uiStore = reactive({
  isRhsOpen: true,
  isLhsOpen: false,
  rhsView: null as string | null,
  closeRhs: vi.fn(),
  closeLhs: vi.fn(),
})

const channelStore = reactive({
  currentChannelId: null as string | null,
})

vi.mock('../../features/ui/stores/uiStore', () => ({
  useUIStore: () => uiStore,
}))

vi.mock('@/features/channels/stores/channelStore', () => ({
  useChannelStore: () => channelStore,
}))

vi.mock('../../composables/useBreakpoints', () => ({
  useBreakpoints: () => ({
    isMobile,
    isTablet,
    isDesktop: computed(() => !isMobile.value && !isTablet.value),
    isMobileOrTablet: computed(() => isMobile.value || isTablet.value),
  }),
}))

describe('RightSidebar width', () => {
  beforeEach(() => {
    isMobile.value = false
    isTablet.value = false
    uiStore.isRhsOpen = true
    uiStore.rhsView = null
  })

  it('does not apply a fixed width utility on its root aside', () => {
    const wrapper = mount(RightSidebar)
    const aside = wrapper.find('aside')

    expect(aside.exists()).toBe(true)
    expect(aside.classes()).not.toContain('w-[400px]')
  })

  it('uses AppShell responsive width classes without w-[400px] overriding them', async () => {
    const wrapper = mount(AppShell, {
      global: {
        stubs: {
          GlobalHeader: true,
          TeamRail: true,
          ChannelSidebar: true,
        },
      },
    })

    isMobile.value = true
    isTablet.value = false
    await nextTick()
    expect(wrapper.find('aside').classes()).toContain('w-[85%]')
    expect(wrapper.find('aside').classes()).not.toContain('w-[400px]')

    isMobile.value = false
    isTablet.value = true
    await nextTick()
    expect(wrapper.find('aside').classes()).toContain('w-[360px]')
    expect(wrapper.find('aside').classes()).not.toContain('w-[400px]')

    isMobile.value = false
    isTablet.value = false
    await nextTick()
    expect(wrapper.find('aside').classes()).toContain('w-[var(--rhs-width)]')
    expect(wrapper.find('aside').classes()).not.toContain('w-[400px]')
  })
})
