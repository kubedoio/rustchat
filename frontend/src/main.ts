import { createApp } from 'vue'
import { createPinia } from 'pinia'
import './style.css'
import 'highlight.js/styles/github-dark.css'
import App from './App.vue'
import router from './router'
import { useThemeStore } from './features/theme/stores/themeStore'

const app = createApp(App)
const pinia = createPinia()
app.use(pinia)
app.use(router)

useThemeStore(pinia).applyAppearance()

app.mount('#app')

// The E2E helper bundle is compiled and installed only when the live stack
// explicitly requests it. Vite replaces this env expression at build time, so a
// production build removes the dynamic import (and the helper chunk) entirely.
if (import.meta.env.VITE_E2E === 'true') {
  void import('./e2e/testHelpers').then(({ installE2ETestHelpers }) => {
    installE2ETestHelpers()
  })
}
