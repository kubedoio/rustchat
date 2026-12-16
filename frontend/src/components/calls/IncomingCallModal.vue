<script setup lang="ts">
import { useCallsStore } from '@/features/calls'
import { computed, ref } from 'vue'
import { Phone, PhoneOff } from 'lucide-vue-next'

const callsStore = useCallsStore()
const isJoining = ref(false)

const incomingCall = computed(() => callsStore.incomingCall)
const acceptFailure = computed(() => {
  const failure = callsStore.callFailure
  const incoming = incomingCall.value
  if (!failure || failure.action !== 'accept' || !incoming) return null
  return failure.channelId === incoming.channelId ? failure.reason : null
})

const accept = async () => {
  if (!incomingCall.value || isJoining.value) return
  const channelId = incomingCall.value.channelId
  isJoining.value = true
  try {
    // joinCall resolves the active call from the channel via the calls API.
    await callsStore.joinCall(channelId, 'accept')
    callsStore.setIncomingCall(null)
  } catch {
    // The store records callFailure.reason; keep the modal open so the user
    // can retry or decline.
  } finally {
    isJoining.value = false
  }
}

const decline = () => {
  if (callsStore.callFailure?.action === 'accept') {
    callsStore.clearCallFailure()
  }
  callsStore.setIncomingCall(null)
}
</script>

<template>
  <div
    v-if="incomingCall"
    data-testid="incoming-call"
    class="fixed top-4 right-4 left-4 sm:left-auto z-50 animate-slide-in"
  >
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="incoming-call-title"
      class="bg-bg-surface-1 rounded-lg shadow-xl border border-border-1 p-4 w-full sm:w-72"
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
        type="button"
        class="mb-3 min-h-11 w-full flex items-center justify-center px-4 py-2 rounded-md shadow-sm text-sm font-medium text-white bg-brand hover:bg-brand-hover focus:outline-none focus:ring-2 focus:ring-offset-2 focus:ring-brand"
        aria-label="Retry accepting call"
        :disabled="isJoining"
        @click="accept"
      >
        Retry
      </button>

      <div class="flex space-x-3">
        <button
          type="button"
          class="min-h-11 flex-1 flex items-center justify-center px-4 py-2 border border-transparent rounded-md shadow-sm text-sm font-medium text-white bg-danger hover:bg-danger/90 focus:outline-none focus:ring-2 focus:ring-offset-2 focus:ring-danger"
          aria-label="Decline call"
          @click="decline"
        >
          <PhoneOff class="w-4 h-4 mr-2" />
          Decline
        </button>
        <button
          type="button"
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
