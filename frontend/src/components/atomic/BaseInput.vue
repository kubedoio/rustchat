<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{
  modelValue: string
  label?: string
  id?: string
  type?: string
  placeholder?: string
  required?: boolean
  error?: string
  disabled?: boolean
}>()

defineEmits(['update:modelValue'])

const inputId = computed(() => props.id || `input-${Math.random().toString(36).slice(2, 9)}`)
</script>

<template>
  <div class="space-y-1">
    <label v-if="label" :for="inputId" class="block text-sm font-medium text-gray-700">
      {{ label }}
    </label>
    <div class="relative rounded-md shadow-sm">
      <input
        :id="inputId"
        :type="type || 'text'"
        :value="modelValue"
        :placeholder="placeholder"
        :required="required"
        :disabled="disabled"
        :aria-invalid="error ? 'true' : undefined"
        :aria-describedby="error ? `${inputId}-error` : undefined"
        class="block min-h-11 w-full rounded-lg border border-gray-300 px-3 py-2 text-base transition-colors focus:border-primary focus:ring-2 focus:ring-primary/20 pointer-fine:min-h-9 pointer-fine:text-sm"
        :class="[
          error
            ? 'border-red-300 text-red-900 placeholder-red-300 focus:border-red-500 focus:ring-red-500'
            : '',
          disabled ? 'bg-gray-100 cursor-not-allowed' : '',
        ]"
        @input="$emit('update:modelValue', ($event.target as HTMLInputElement).value)"
      />
    </div>
    <p v-if="error" :id="`${inputId}-error`" class="mt-2 text-sm text-red-600">{{ error }}</p>
  </div>
</template>
