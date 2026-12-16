import { useMediaQuery } from '@vueuse/core'
import { computed } from 'vue'

export function useBreakpoints() {
  const isDesktop = useMediaQuery('(min-width: 1024px)')
  const isMobile = useMediaQuery('(max-width: 767px)')
  const isTablet = computed(() => !isDesktop.value && !isMobile.value)
  const isMobileOrTablet = computed(() => !isDesktop.value)

  return {
    isMobile,
    isTablet,
    isDesktop,
    isMobileOrTablet,
  }
}
