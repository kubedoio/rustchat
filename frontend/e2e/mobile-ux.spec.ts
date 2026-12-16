import { expect, test, type Locator, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
} from './support/live'

// D9: the epic's axe smoke needs @axe-core/playwright, which is gated on
// maintainer approval for a new dependency. These tests use Playwright's
// built-in role/label queries as the accessible-name smoke instead.
test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

const MIN_TOUCH_TARGET = 44
const VIEWPORT_TOLERANCE = 1

async function expectNoHorizontalOverflow(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => ({
    documentScrollWidth: document.documentElement.scrollWidth,
    bodyScrollWidth: document.body.scrollWidth,
    innerWidth: window.innerWidth,
  }))

  expect(
    metrics.documentScrollWidth,
    `document scrollWidth ${metrics.documentScrollWidth} exceeds viewport ${metrics.innerWidth}`
  ).toBeLessThanOrEqual(metrics.innerWidth)
  expect(
    metrics.bodyScrollWidth,
    `body scrollWidth ${metrics.bodyScrollWidth} exceeds viewport ${metrics.innerWidth}`
  ).toBeLessThanOrEqual(metrics.innerWidth)
}

async function expectPrimaryControl(locator: Locator, label: string): Promise<void> {
  await expect(locator, `${label} should be visible`).toBeVisible()
  const box = await locator.boundingBox()
  expect(box, `${label} should have a layout box`).not.toBeNull()
  expect(box!.width, `${label} width`).toBeGreaterThanOrEqual(MIN_TOUCH_TARGET)
  expect(box!.height, `${label} height`).toBeGreaterThanOrEqual(MIN_TOUCH_TARGET)

  const viewport = locator.page().viewportSize()
  expect(viewport).not.toBeNull()
  expect(box!.x, `${label} left edge`).toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
  expect(box!.y, `${label} top edge`).toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
  expect(box!.x + box!.width, `${label} right edge`).toBeLessThanOrEqual(
    viewport!.width + VIEWPORT_TOLERANCE
  )
  expect(box!.y + box!.height, `${label} bottom edge`).toBeLessThanOrEqual(
    viewport!.height + VIEWPORT_TOLERANCE
  )
}

test.describe('Mobile UX baseline (390x844)', () => {
  test('login view has no horizontal scroll and accessible 44px primary controls', async ({
    page,
  }) => {
    await page.goto('/login')

    const email = page.getByLabel('Email address')
    const password = page.getByLabel('Password')
    const submit = page.getByRole('button', { name: 'Sign in to your account' })

    await expect(email).toBeVisible()
    await expect(password).toBeVisible()
    await expect(submit).toBeVisible()

    await expectNoHorizontalOverflow(page)

    await expectPrimaryControl(email, 'Email input')
    await expectPrimaryControl(password, 'Password input')
    await expectPrimaryControl(submit, 'Sign in button')
  })
})

test.describe('Mobile channel and composer baseline against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test('channel view has no horizontal scroll, accessible names and 44px primary actions', async ({
    page,
  }) => {
    clearLiveRateLimits()
    const state = loadLiveState()
    await openLiveApp(page, state.admin.token)

    const channelItem = page.locator(`[data-channel-id="${state.channels.general.id}"]`)
    if (!(await channelItem.isVisible())) {
      await page.getByRole('button', { name: 'Toggle navigation menu' }).click()
    }
    await selectLiveChannel(page, state.channels.general)

    await expectNoHorizontalOverflow(page)

    const headerControls: Array<[Locator, string]> = [
      [page.getByRole('button', { name: 'Toggle navigation menu' }), 'Mobile menu toggle'],
      [page.getByRole('button', { name: 'Search' }), 'Mobile search toggle'],
      [page.getByRole('button', { name: 'Notifications' }), 'Notifications'],
      [page.getByRole('button', { name: 'Activity feed' }), 'Activity feed'],
      [page.getByRole('button', { name: 'User menu' }), 'User menu'],
    ]
    for (const [control, label] of headerControls) {
      await expectPrimaryControl(control, label)
    }

    const composer = page.getByRole('textbox', { name: 'Message composer' })
    await expectPrimaryControl(composer, 'Message composer')

    const composerControls: Array<[Locator, string]> = [
      [page.getByRole('button', { name: 'Attach file' }), 'Attach file'],
      [page.getByRole('button', { name: 'Insert emoji' }), 'Insert emoji'],
      [page.getByRole('button', { name: /^(Start audio call|Show active call)$/ }), 'Audio call'],
      [page.getByRole('button', { name: 'Bold' }), 'Bold formatting'],
      [page.getByTestId('send-button'), 'Send message'],
    ]
    for (const [control, label] of composerControls) {
      await expectPrimaryControl(control, label)
    }
  })
})
