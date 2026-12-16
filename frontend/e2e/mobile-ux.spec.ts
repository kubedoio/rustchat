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
const CHROMIUM_ONLY = 'mobile emulation requires Chromium'

async function expectNoHorizontalOverflow(page: Page, contextLabel = 'page'): Promise<void> {
  await expect
    .poll(
      async () =>
        page.evaluate(() => {
          const tolerance = 1
          const viewportWidth = window.innerWidth
          const issues: string[] = []
          const root = document.querySelector('[data-testid="app-shell"]') ?? document.body

          const describeElement = (el: Element): string => {
            const htmlEl = el as HTMLElement
            const testId = htmlEl.dataset?.testid
            const id = htmlEl.id ? `#${htmlEl.id}` : ''
            const className =
              typeof htmlEl.className === 'string' && htmlEl.className
                ? `.${htmlEl.className.trim().split(/\s+/).slice(0, 3).join('.')}`
                : ''
            const ariaLabel = htmlEl.getAttribute('aria-label')
            return `${el.tagName.toLowerCase()}${id}${testId ? `[data-testid="${testId}"]` : ''}${className}${ariaLabel ? `[aria-label="${ariaLabel}"]` : ''}`
          }

          const documentScrollWidth = document.documentElement.scrollWidth
          if (documentScrollWidth > viewportWidth + tolerance) {
            issues.push(
              `document scrollWidth ${documentScrollWidth} exceeds viewport ${viewportWidth}`
            )
          }
          const bodyScrollWidth = document.body.scrollWidth
          if (bodyScrollWidth > viewportWidth + tolerance) {
            issues.push(`body scrollWidth ${bodyScrollWidth} exceeds viewport ${viewportWidth}`)
          }

          const hasHorizontalScrollAncestor = (el: Element): boolean => {
            let ancestor = el.parentElement
            while (
              ancestor &&
              ancestor !== document.body &&
              ancestor !== document.documentElement
            ) {
              const style = getComputedStyle(ancestor)
              if (style.overflowX === 'auto' || style.overflowX === 'scroll') {
                return true
              }
              ancestor = ancestor.parentElement
            }
            return false
          }

          for (const el of Array.from(root.querySelectorAll('*'))) {
            const style = getComputedStyle(el)
            if (
              style.display === 'none' ||
              style.visibility === 'hidden' ||
              style.visibility === 'collapse'
            ) {
              continue
            }
            const rect = el.getBoundingClientRect()
            if (rect.width < 1 || rect.height < 1) continue
            if (hasHorizontalScrollAncestor(el)) continue

            if (rect.left < -tolerance || rect.right > viewportWidth + tolerance) {
              issues.push(
                `${describeElement(el)} bounds [${rect.left.toFixed(1)}, ${rect.right.toFixed(1)}] exceed viewport ${viewportWidth}`
              )
            }
            if (
              style.overflowX === 'visible' &&
              el.clientWidth > 0 &&
              el.scrollWidth > el.clientWidth + tolerance
            ) {
              issues.push(
                `${describeElement(el)} scrollWidth ${el.scrollWidth} exceeds clientWidth ${el.clientWidth}`
              )
            }
          }

          if (root !== document.body) {
            const rootStyle = getComputedStyle(root)
            if (
              rootStyle.overflowX === 'visible' &&
              root.clientWidth > 0 &&
              root.scrollWidth > root.clientWidth + tolerance
            ) {
              issues.push(
                `${describeElement(root)} scrollWidth ${root.scrollWidth} exceeds clientWidth ${root.clientWidth}`
              )
            }
          }

          return issues.slice(0, 25)
        }),
      {
        message: `${contextLabel} should not overflow horizontally at 390px`,
        timeout: 5000,
      }
    )
    .toEqual([])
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
  test.skip(({ browserName }) => browserName !== 'chromium', CHROMIUM_ONLY)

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

    await expectNoHorizontalOverflow(page, 'login view')

    await expectPrimaryControl(email, 'Email input')
    await expectPrimaryControl(password, 'Password input')
    await expectPrimaryControl(submit, 'Sign in button')
  })
})

test.describe('Mobile channel and composer baseline against the live backend', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', CHROMIUM_ONLY)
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
    await expect(channelItem).toBeVisible()
    await expectNoHorizontalOverflow(page, 'mobile navigation drawer open')

    await selectLiveChannel(page, state.channels.general)
    await expectNoHorizontalOverflow(page, 'channel view')

    const headerControls: Array<[Locator, string]> = [
      [page.getByRole('button', { name: 'Toggle navigation menu' }), 'Mobile menu toggle'],
      [page.getByRole('button', { name: 'Search' }), 'Mobile search toggle'],
      [page.getByRole('button', { name: 'Notifications' }), 'Notifications'],
      [page.getByRole('button', { name: 'Activity feed' }), 'Activity feed'],
      [page.getByRole('button', { name: /^User menu for / }), 'User menu'],
    ]
    for (const [control, label] of headerControls) {
      await expectPrimaryControl(control, label)
    }

    const composer = page.getByRole('textbox', { name: 'Message composer' })
    await expectPrimaryControl(composer, 'Message composer')

    const audioCall = page.getByTestId('audio-call-button')
    await expect(audioCall).toHaveAccessibleName(/^(Start audio call|Show active call)$/)

    const composerControls: Array<[Locator, string]> = [
      [page.getByRole('button', { name: 'Attach file' }), 'Attach file'],
      [page.getByRole('button', { name: 'Insert emoji' }), 'Insert emoji'],
      [page.getByRole('button', { name: 'Toggle formatting toolbar' }), 'Formatting toggle'],
      [audioCall, 'Audio call'],
      [page.getByRole('button', { name: 'Bold' }), 'Bold formatting'],
      [page.getByTestId('send-button'), 'Send message'],
    ]
    for (const [control, label] of composerControls) {
      await expectPrimaryControl(control, label)
    }

    const formattingHelp = page.getByTestId('formatting-help')
    await page.getByRole('button', { name: 'Formatting help' }).click()
    await expect(formattingHelp).toBeVisible()
    await expectNoHorizontalOverflow(page, 'formatting help popover open')
    const helpBox = await formattingHelp.boundingBox()
    expect(helpBox, 'Formatting help should have a layout box').not.toBeNull()
    const viewport = page.viewportSize()!
    expect(helpBox!.x, 'Formatting help left edge').toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
    expect(helpBox!.x + helpBox!.width, 'Formatting help right edge').toBeLessThanOrEqual(
      viewport.width + VIEWPORT_TOLERANCE
    )
    await page.getByRole('button', { name: 'Formatting help' }).click()
    await expect(formattingHelp).toBeHidden()

    const previewToggle = page.getByRole('button', { name: 'Toggle markdown preview' })
    await previewToggle.click()
    await expect(previewToggle).toHaveAttribute('aria-pressed', 'true')
    await expect(page.locator('.markdown-preview')).toBeVisible()
    await expectNoHorizontalOverflow(page, 'markdown preview open')
  })
})
