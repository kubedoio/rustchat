<script setup lang="ts">
import { useCallsStore } from '@/features/calls'
import { computed, nextTick, onBeforeUnmount, ref, watchEffect } from 'vue'
import { Phone, PhoneOff } from 'lucide-vue-next'

const callsStore = useCallsStore()
const isJoining = ref(false)
const dialog = ref<HTMLElement | null>(null)
let acceptToken = 0
let latestAcceptToken = 0
let restoreTarget: HTMLElement | null = null

const incomingCall = computed(() => callsStore.incomingCall)
const acceptFailure = computed(() => {
  const f = callsStore.callFailure
  return f?.action === 'accept' && f.channelId === incomingCall.value?.channelId ? f.reason : null
})
const clearFailure = (channelId = incomingCall.value?.channelId) => {
  if (callsStore.callFailure?.action === 'accept' && callsStore.callFailure.channelId === channelId)
    callsStore.clearCallFailure()
}
const resetFocus = () => (restoreTarget?.focus(), (restoreTarget = null))
const onKeydown = (event: KeyboardEvent) => {
  if (!incomingCall.value) return
  if (event.key === 'Escape') return decline()
  if (event.key !== 'Tab' || !dialog.value) return
  const items = Array.from(dialog.value.querySelectorAll<HTMLElement>('button:not([disabled])'))
  event.preventDefault()
  const i = items.indexOf(document.activeElement as HTMLElement) + (event.shiftKey ? -1 : 1)
  items[(i + items.length) % items.length]?.focus()
}
document.addEventListener('keydown', onKeydown)
watchEffect(async () => {
  if (!incomingCall.value) return resetFocus()
  const label = isJoining.value ? 'Decline' : acceptFailure.value ? 'Retry' : 'Accept'
  restoreTarget ??= document.activeElement as HTMLElement | null
  await nextTick()
  dialog.value?.querySelector<HTMLButtonElement>(`[aria-label^="${label}"]`)?.focus()
})

const accept = async () => {
  if (!incomingCall.value || isJoining.value) return
  const channelId = incomingCall.value.channelId
  const token = ++acceptToken
  latestAcceptToken = token
  isJoining.value = true
  try {
    await callsStore.joinCall(channelId, 'accept')
    if (token !== acceptToken)
      return callsStore.currentCall?.channelId === channelId ? callsStore.leaveCall() : undefined
    if (incomingCall.value?.channelId === channelId) callsStore.setIncomingCall(null)
  } catch {
    if (token !== acceptToken && token === latestAcceptToken) clearFailure(channelId)
  }
  if (token === acceptToken) isJoining.value = false
}

const decline = () => {
  acceptToken++
  isJoining.value = false
  clearFailure()
  callsStore.setIncomingCall(null)
}

onBeforeUnmount(() => {
  document.removeEventListener('keydown', onKeydown)
  acceptToken++
  resetFocus()
  clearFailure()
})
</script>

<template>
  <div v-if="incomingCall" class="fixed top-4 right-4 z-50 animate-slide-in">
    <div
      ref="dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="incoming-call-title"
      class="bg-bg-surface-1 rounded-lg shadow-xl border border-border-1 p-4 w-72"
    >
      <div class="flex items-center space-x-3 mb-4">
        <div class="w-10 h-10 rounded-full bg-primary/10 flex items-center justify-center">
          <Phone class="w-5 h-5 text-primary animate-pulse" />
        </div>
        <div>
          <h3 id="incoming-call-title" class="font-medium text-text-1">Incoming Call</h3>
          <p class="text-sm text-text-3">Channel Call</p>
        </div>
      </div>

      <div
        v-if="acceptFailure"
        role="alert"
        data-testid="incoming-call-error"
        class="mb-3 rounded-r-2 border border-danger/40 bg-danger/10 p-2 text-sm text-danger"
      >
        {{ acceptFailure }}
      </div>

      <button
        v-if="acceptFailure"
        class="mb-3 min-h-11 w-full flex items-center justify-center px-4 py-2 rounded-md shadow-sm text-sm font-medium text-white bg-brand hover:bg-brand-hover focus:outline-none focus:ring-2 focus:ring-offset-2 focus:ring-brand"
        aria-label="Retry accepting call"
        :disabled="isJoining"
        @click="accept"
      >
        Retry
      </button>

      <div class="flex space-x-3">
        <button
          class="min-h-11 flex-1 flex items-center justify-center px-4 py-2 border border-transparent rounded-md shadow-sm text-sm font-medium text-white bg-danger hover:bg-danger/90 focus:outline-none focus:ring-2 focus:ring-offset-2 focus:ring-danger"
          aria-label="Decline call"
          @click="decline"
        >
          <PhoneOff class="w-4 h-4 mr-2" />
          Decline
        </button>
        <button
          class="min-h-11 flex-1 flex items-center justify-center px-4 py-2 border border-transparent rounded-md shadow-sm text-sm font-medium text-white bg-success hover:bg-success/90 focus:outline-none focus:ring-2 focus:ring-offset-2 focus:ring-success disabled:opacity-60"
          :aria-label="isJoining ? 'Joining call' : 'Accept call'"
          :disabled="isJoining"
          @click="accept"
        >
          <Phone class="w-4 h-4 mr-2" />
          {{ isJoining ? 'Joining...' : 'Accept' }}
        </button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.animate-slide-in {
  animation: slideIn 0.3s ease-out;
}
@keyframes slideIn {
  from {
    transform: translateX(100%);
    opacity: 0;
  }
  to {
    transform: translateX(0);
    opacity: 1;
  }
}
</style>
