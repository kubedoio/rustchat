import { defineConfig, devices } from '@playwright/test'

const baseURL = process.env.PLAYWRIGHT_BASE_URL || 'http://localhost:3000'
const useWebServer = process.env.PLAYWRIGHT_WEB_SERVER === '1'
const liveRun = process.env.PLAYWRIGHT_LIVE === '1'
const liveJsonOutput = process.env.PLAYWRIGHT_JSON_OUTPUT_FILE || 'test-results/live-results.json'

export default defineConfig({
  testDir: './e2e',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: liveRun ? 0 : process.env.CI ? 2 : 0,
  // Live specs mutate channels, uploads and presence, so run them serially.
  workers: liveRun ? 1 : process.env.CI ? 2 : undefined,
  // The live WebSocket spec intentionally observes real 5s/30s transitions.
  timeout: liveRun ? 90000 : 30000,
  // Keep the per-run JSON report outside the artifact directory: Playwright
  // clears `outputDir` at the start of each run, which must not delete the
  // previous run's checked result file.
  outputDir: liveRun ? 'test-results/artifacts' : 'test-results',
  reporter: liveRun ? [['html'], ['json', { outputFile: liveJsonOutput }]] : 'html',
  globalSetup: liveRun ? './e2e/global-setup.ts' : undefined,
  use: {
    baseURL,
    trace: 'on-first-retry',
  },
  webServer: useWebServer
    ? {
        command: 'npm run dev -- --host 127.0.0.1 --port 4173',
        url: 'http://127.0.0.1:4173',
        reuseExistingServer: !process.env.CI,
        timeout: 120000,
      }
    : undefined,
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'firefox',
      use: { ...devices['Desktop Firefox'] },
    },
    {
      name: 'webkit',
      use: { ...devices['Desktop Safari'] },
    },
  ],
})
