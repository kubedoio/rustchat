<script setup lang="ts">
import { ref, watch } from 'vue'
import { Camera } from 'lucide-vue-next'
import BaseButton from '../../atomic/BaseButton.vue'
import BaseInput from '../../atomic/BaseInput.vue'
import { v4Api } from '../../../api/client'
import { useAuthStore } from '../../../features/auth/stores/authStore'
import { usersApi } from '../../../api/users'
import { MAX_PROFILE_IMAGE_SIZE } from '../../../constants'
import { getApiErrorMessage } from '@/core/errors/errorUtils'

const auth = useAuthStore()
const loading = ref(false)
const loggingOutAll = ref(false)
const error = ref('')
const success = ref('')
const fileInput = ref<HTMLInputElement | null>(null)

// Profile form fields
const username = ref('')
const displayName = ref('')
const avatarUrl = ref('')
const firstName = ref('')
const lastName = ref('')
const nickname = ref('')
const position = ref('')

// Status fields
const statusText = ref('')
const statusEmoji = ref('')

const errorClass = 'rounded-r-2 border border-danger/20 bg-danger/10 p-3 text-sm text-danger'
const successClass = 'rounded-r-2 border border-success/20 bg-success/10 p-3 text-sm text-success'
const sectionClass = 'rounded-r-3 border border-border-1 bg-bg-surface-1 p-5 shadow-1'
const sectionHeaderClass = 'border-b border-border-1 pb-3'
const sectionTitleClass = 'text-sm font-semibold tracking-[0.01em] text-text-1'
const sectionBodyClass = 'mt-4 space-y-4'
const helperTextClass = 'text-xs text-text-3'
const readOnlyCardClass =
  'rounded-r-2 border border-border-1 bg-bg-surface-2 px-3 py-2 text-sm text-text-3 break-all'

// Initialize from auth user
watch(
  () => auth.user,
  user => {
    if (user) {
      username.value = user.username || ''
      displayName.value = user.display_name || ''
      avatarUrl.value = user.avatar_url || ''
      firstName.value = user.first_name || ''
      lastName.value = user.last_name || ''
      nickname.value = user.nickname || ''
      position.value = user.position || ''
      statusText.value = user.status_text || ''
      statusEmoji.value = user.status_emoji || ''
    }
  },
  { immediate: true }
)

async function handleFileUpload(event: Event) {
  const input = event.target as HTMLInputElement
  if (input.files && input.files[0]) {
    const file = input.files[0]

    if (!file.type.startsWith('image/')) {
      error.value = 'Please select a valid image file'
      return
    }

    if (file.size > MAX_PROFILE_IMAGE_SIZE) {
      error.value = 'Image size must be less than 5MB'
      return
    }

    loading.value = true
    error.value = ''

    try {
      const formData = new FormData()
      formData.append('image', file)

      await v4Api.post(`/users/${auth.user?.id}/image`, formData)
      await auth.fetchMe()
      avatarUrl.value = auth.user?.avatar_url || ''
      success.value = 'Avatar uploaded successfully!'
    } catch (e: unknown) {
      error.value = getApiErrorMessage(e) || 'Failed to upload avatar'
    } finally {
      loading.value = false
      input.value = ''
    }
  }
}

async function handleSaveProfile() {
  if (!auth.user) return

  loading.value = true
  error.value = ''
  success.value = ''

  try {
    await v4Api.put('/users/me/patch', {
      first_name: firstName.value || undefined,
      last_name: lastName.value || undefined,
      nickname: nickname.value || undefined,
      position: position.value || undefined,
    })

    await usersApi.update(auth.user.id, {
      username: username.value,
      display_name: displayName.value,
      avatar_url: avatarUrl.value,
    })

    await auth.fetchMe()
    success.value = 'Profile updated successfully!'
    setTimeout(() => (success.value = ''), 3000)
  } catch (e: unknown) {
    error.value = getApiErrorMessage(e) || 'Failed to update profile'
  } finally {
    loading.value = false
  }
}

async function handleSaveStatus() {
  loading.value = true
  error.value = ''
  success.value = ''

  try {
    await auth.updateStatus({
      text: statusText.value,
      emoji: statusEmoji.value,
    })
    success.value = 'Status updated successfully!'
    setTimeout(() => (success.value = ''), 3000)
  } catch (e: unknown) {
    error.value = 'Failed to update status'
  } finally {
    loading.value = false
  }
}

function getLogoutAllErrorMessage(e: unknown): string {
  const candidate = e as { data?: unknown; response?: { data?: unknown } } | null
  for (const payload of [candidate?.data, candidate?.response?.data]) {
    const record = payload as { message?: unknown; error?: unknown } | null
    const nested = record?.error as { message?: unknown } | string | null | undefined
    const detail = record?.message ?? (typeof nested === 'string' ? nested : nested?.message)
    if (typeof detail === 'string' && detail.trim()) return detail
  }
  return getApiErrorMessage(e) || 'Failed to log out of all devices'
}

async function handleLogoutAll() {
  if (loggingOutAll.value) return
  loggingOutAll.value = true
  error.value = ''
  success.value = ''
  try {
    await auth.logoutAllDevices()
  } catch (e: unknown) {
    error.value = getLogoutAllErrorMessage(e)
  } finally {
    loggingOutAll.value = false
  }
}
</script>

<template>
  <div class="space-y-6">
    <!-- Messages -->
    <div v-if="error" :class="errorClass">
      {{ error }}
    </div>
    <div v-if="success" :class="successClass">
      {{ success }}
    </div>

    <!-- Profile Section -->
    <div :class="sectionClass">
      <div :class="sectionHeaderClass">
        <h4 :class="sectionTitleClass">Profile Information</h4>
        <p class="mt-1 text-xs text-text-3">
          Keep your identity details current so teammates can recognize and trust who is speaking.
        </p>
      </div>

      <div :class="sectionBodyClass">
        <!-- Avatar -->
        <div class="flex items-center space-x-4">
          <div class="relative group">
            <div
              class="flex h-16 w-16 items-center justify-center overflow-hidden rounded-full bg-brand text-xl font-bold text-brand-foreground ring-2 ring-transparent transition-all group-hover:ring-brand/35 sm:h-20 sm:w-20 sm:text-2xl"
            >
              <img
                v-if="avatarUrl"
                :src="avatarUrl"
                alt="Avatar"
                class="h-full w-full object-cover"
              />
              <span v-else>{{ auth.user?.username?.charAt(0).toUpperCase() || 'U' }}</span>
            </div>
            <button
              type="button"
              class="absolute bottom-0 right-0 flex h-7 w-7 items-center justify-center rounded-full border-2 border-bg-surface-1 bg-brand text-brand-foreground shadow-1 transition-standard hover:bg-brand-hover sm:h-8 sm:w-8"
              @click="fileInput?.click()"
            >
              <Camera class="h-3.5 w-3.5 sm:h-4 sm:w-4" />
            </button>
            <input
              ref="fileInput"
              type="file"
              accept="image/*"
              class="hidden"
              @change="handleFileUpload"
            />
          </div>
          <div>
            <p class="text-sm font-semibold text-text-1">{{ auth.user?.username }}</p>
            <p :class="helperTextClass">
              <button
                type="button"
                class="font-medium text-brand transition-standard hover:text-brand-hover"
                @click="fileInput?.click()"
              >
                Upload a new photo
              </button>
            </p>
          </div>
        </div>

        <!-- Form Fields -->
        <div class="grid grid-cols-1 gap-4">
          <BaseInput
            v-model="username"
            label="Username"
            placeholder="your_username"
            :disabled="loading"
          />
          <BaseInput
            v-model="displayName"
            label="Display Name"
            placeholder="Your Name"
            :disabled="loading"
          />
          <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <BaseInput
              v-model="firstName"
              label="First Name"
              placeholder="John"
              :disabled="loading"
            />
            <BaseInput v-model="lastName" label="Last Name" placeholder="Doe" :disabled="loading" />
          </div>
          <BaseInput v-model="nickname" label="Nickname" placeholder="Johnny" :disabled="loading" />
          <BaseInput
            v-model="position"
            label="Position"
            placeholder="Software Engineer"
            :disabled="loading"
          />
          <BaseInput
            v-model="avatarUrl"
            label="Avatar URL"
            placeholder="https://example.com/avatar.jpg"
            :disabled="loading"
          />
          <div class="space-y-1">
            <label class="block text-sm font-medium text-text-2">Email</label>
            <div :class="readOnlyCardClass">
              {{ auth.user?.email }}
            </div>
          </div>
        </div>

        <div class="flex justify-end">
          <BaseButton :loading="loading" @click="handleSaveProfile">Save Profile</BaseButton>
        </div>
      </div>
    </div>

    <!-- Status Section -->
    <div :class="sectionClass">
      <div :class="sectionHeaderClass">
        <h4 :class="sectionTitleClass">Custom Status</h4>
        <p class="mt-1 text-xs text-text-3">
          Share quick context with teammates when you are heads-down, away, or on call.
        </p>
      </div>

      <div :class="sectionBodyClass">
        <div class="space-y-4">
          <div class="flex space-x-2">
            <div class="w-12">
              <BaseInput
                v-model="statusEmoji"
                placeholder="😀"
                class="text-center"
                :disabled="loading"
              />
            </div>
            <div class="flex-1">
              <BaseInput
                v-model="statusText"
                placeholder="What's your status?"
                :disabled="loading"
              />
            </div>
          </div>
          <p :class="helperTextClass">
            Enter an emoji and a short message to describe your status.
          </p>
        </div>

        <div class="flex justify-end">
          <BaseButton :loading="loading" @click="handleSaveStatus">Update Status</BaseButton>
        </div>
      </div>
    </div>

    <!-- Sessions Section -->
    <div :class="sectionClass">
      <div :class="sectionHeaderClass">
        <h4 :class="sectionTitleClass">Active Sessions</h4>
        <p class="mt-1 text-xs text-text-3">
          Sign out of this account on every device and browser.
        </p>
      </div>

      <div :class="sectionBodyClass">
        <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <p :class="helperTextClass">
            This signs out this device too and requires signing in again.
          </p>
          <BaseButton
            type="button"
            variant="danger"
            data-testid="logout-all-button"
            :loading="loggingOutAll"
            :disabled="loading || loggingOutAll"
            @click="handleLogoutAll"
          >
            Log out of all devices
          </BaseButton>
        </div>
      </div>
    </div>
  </div>
</template>
