<script setup lang="ts">
defineProps<{
  type?: 'button' | 'submit' | 'reset'
  variant?: 'primary' | 'secondary' | 'danger'
  loading?: boolean
  block?: boolean
}>()
</script>

<template>
  <button
    :type="type || 'button'"
    :class="[
      'inline-flex min-h-11 items-center justify-center rounded-md border border-transparent px-4 py-2 text-sm font-medium shadow-sm transition-colors focus:outline-none focus:ring-2 focus:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50 pointer-fine:min-h-9',
      variant === 'secondary'
        ? 'text-gray-700 bg-white border-gray-300 hover:bg-gray-50 focus:ring-primary'
        : variant === 'danger'
          ? 'text-white bg-red-600 hover:bg-red-700 focus:ring-red-500'
          : 'text-brand-foreground bg-primary hover:bg-brand-hover focus:ring-primary',
      block ? 'w-full' : '',
    ]"
    :disabled="loading"
  >
    <svg
      v-if="loading"
      class="animate-spin -ml-1 mr-2 h-4 w-4"
      xmlns="http://www.w3.org/2000/svg"
      fill="none"
      viewBox="0 0 24 24"
    >
      <circle
        class="opacity-25"
        cx="12"
        cy="12"
        r="10"
        stroke="currentColor"
        stroke-width="4"
      ></circle>
      <path
        class="opacity-75"
        fill="currentColor"
        d="M4 12a8 8 0 018-8V0C5.373 0 0 5.373 0 12h4zm2 5.291A7.962 7.962 0 014 12H0c0 3.042 1.135 5.824 3 7.938l3-2.647z"
      ></path>
    </svg>
    <slot />
  </button>
</template>
