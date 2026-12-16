<template>
  <div
    v-if="isOpen"
    class="fixed inset-0 z-50 overflow-y-auto"
    aria-labelledby="video-call-title"
    role="dialog"
    aria-modal="true"
    @keydown.tab="cycleFocus"
  >
    <div
      class="flex items-end justify-center min-h-screen pt-4 px-4 pb-20 text-center sm:block sm:p-0"
    >
      <div
        class="fixed inset-0 bg-gray-500 bg-opacity-75 transition-opacity"
        aria-hidden="true"
        @click="close"
      ></div>
      <span class="hidden sm:inline-block sm:align-middle sm:h-screen" aria-hidden="true"
        >&#8203;</span
      >
      <div
        class="inline-block align-bottom bg-white rounded-lg text-left overflow-hidden shadow-xl transform transition-all sm:my-8 sm:align-middle sm:max-w-6xl sm:w-full h-[80vh]"
      >
        <h2 id="video-call-title" class="sr-only">
          {{ allowVideoCall ? 'Video call' : 'Video call unavailable on mobile' }}
        </h2>
        <div class="absolute top-0 right-0 pt-4 pr-4 z-10">
          <button
            ref="closeButton"
            class="flex items-center justify-center min-h-11 min-w-11 bg-gray-800/50 rounded-full text-white hover:text-gray-200 focus:outline-none"
            aria-label="Close video call"
            @click="close"
          >
            <svg class="h-6 w-6" fill="none" viewBox="0 0 24 24" stroke="currentColor">
              <path
                stroke-linecap="round"
                stroke-linejoin="round"
                stroke-width="2"
                d="M6 18L18 6M6 6l12 12"
              />
            </svg>
          </button>
        </div>
        <div v-if="allowVideoCall" class="w-full h-full bg-black">
          <iframe
            v-if="safeUrl"
            :src="safeUrl"
            class="w-full h-full border-0"
            allow="
              camera;
              microphone;
              display-capture;
              fullscreen;
              clipboard-read;
              clipboard-write;
              web-share;
              autoplay;
            "
          ></iframe>
        </div>
        <div
          v-else
          class="flex h-full w-full flex-col items-center justify-center gap-3 bg-bg-surface-1 p-6 text-center"
        >
          <h3 class="text-base font-semibold text-text-1">Video calls are unavailable on mobile</h3>
          <p class="text-sm text-text-2">Audio-only mobile calls. Use desktop for video.</p>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watchEffect } from 'vue'
import { normalizeSafeHttpUrl } from '../../utils/safeUrl'
import { useBreakpoints } from '../../composables/useBreakpoints'

const props = defineProps<{
  isOpen: boolean
  url: string | null
}>()

const { isMobileOrTablet } = useBreakpoints()
const safeUrl = computed(() => normalizeSafeHttpUrl(props.url))
const allowVideoCall = computed(() => !isMobileOrTablet.value)

const emit = defineEmits<{
  (e: 'close'): void
}>()

const closeButton = ref<HTMLButtonElement | null>(null)
let restoreTarget: HTMLElement | null = null
const restoreFocus = () => (restoreTarget?.focus(), (restoreTarget = null))
const onEscape = (event: KeyboardEvent) => event.key === 'Escape' && props.isOpen && emit('close')

watchEffect(async onCleanup => {
  if (!props.isOpen) return restoreFocus()
  document.addEventListener('keydown', onEscape)
  onCleanup(() => document.removeEventListener('keydown', onEscape))
  restoreTarget ??= document.activeElement as HTMLElement | null
  await nextTick()
  closeButton.value?.focus()
})
onBeforeUnmount(restoreFocus)

const cycleFocus = (event: KeyboardEvent) => {
  event.preventDefault()
  const root = event.currentTarget as HTMLElement
  const items = Array.from(root.querySelectorAll<HTMLElement>('button, iframe'))
  const i = items.indexOf(document.activeElement as HTMLElement) + (event.shiftKey ? -1 : 1)
  items[(i + items.length) % items.length]?.focus()
}

const close = () => {
  emit('close')
}
</script>
