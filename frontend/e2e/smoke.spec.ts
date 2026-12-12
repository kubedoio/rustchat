import { expect, test } from '@playwright/test'

// Fast, backend-free smoke coverage for the CI job that runs on every frontend
// change. The live specs (auth/composer) replace this coverage once the live
// stack job finishes, but the quick job must not require Postgres/Redis/S3.
test('renders the login form', async ({ page }) => {
  await page.goto('/login')

  await expect(page.locator('#email')).toBeVisible()
  await expect(page.locator('#password')).toBeVisible()
  await expect(page.locator('button[type="submit"]')).toBeVisible()
})
