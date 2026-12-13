import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { fileURLToPath, URL } from 'node:url'

const backendUrl = process.env.PLAYWRIGHT_BACKEND_URL

// https://vite.dev/config/
export default defineConfig({
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  plugins: [vue()],
  // The live E2E stack serves the SPA from Vite and the API from a separate
  // backend origin. VITE_API_URL covers the v1 client; the v4 client uses a
  // relative base URL, so proxy it (and uploaded asset paths) to the backend.
  server: backendUrl
    ? {
        proxy: {
          '/api': { target: backendUrl, changeOrigin: true },
          '/uploads': { target: backendUrl, changeOrigin: true },
        },
      }
    : undefined,
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (!id) {
            return
          }

          if (id.includes('node_modules')) {
            if (
              id.includes('/vue/') ||
              id.includes('/pinia/') ||
              id.includes('/vue-router/') ||
              id.includes('/@vue/')
            ) {
              return 'vendor-vue'
            }

            if (
              id.includes('/highlight.js/') ||
              id.includes('/marked/') ||
              id.includes('/dompurify/')
            ) {
              return 'vendor-markdown'
            }

            if (id.includes('/@vueuse/')) {
              return 'vendor-vueuse'
            }

            return 'vendor'
          }
        },
      },
    },
  },
})
