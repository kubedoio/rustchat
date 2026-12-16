import { expect, test, type Locator, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  seedStoredToken,
  selectLiveChannel,
  waitForLiveHelpers,
} from './support/live'

// D9: the epic's axe smoke needs @axe-core/playwright, which is gated on
// maintainer approval for a new dependency. These tests use Playwright's
// built-in role/label queries as the accessible-name smoke instead.
test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

const MIN_TOUCH_TARGET = 44
const VIEWPORT_TOLERANCE = 1
const CHROMIUM_ONLY = 'mobile emulation requires Chromium'

function detectHorizontalOverflowIssues(): string[] {
  const tolerance = 1
  const viewportWidth = window.innerWidth
  const issues: string[] = []
  const root = document.querySelector('[data-testid="app-shell"]') ?? document.body

  // Only explicitly marked scrollers and markdown code blocks are allowed to
  // scroll horizontally. Everything else, including vertical scroll containers
  // (whose computed overflow-x becomes auto), must fit its own box.
  const intentionalHorizontalScrollerSelector =
    '[data-allows-horizontal-scroll="true"], .markdown-preview pre'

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
    issues.push(`document scrollWidth ${documentScrollWidth} exceeds viewport ${viewportWidth}`)
  }
  const bodyScrollWidth = document.body.scrollWidth
  if (bodyScrollWidth > viewportWidth + tolerance) {
    issues.push(`body scrollWidth ${bodyScrollWidth} exceeds viewport ${viewportWidth}`)
  }

  const clipBoundsByAncestors = (el: Element, rect: DOMRect) => {
    let left = rect.left
    let right = rect.right
    let top = rect.top
    let bottom = rect.bottom
    let clippedByHiddenOrClip = false
    let ancestor = el.parentElement
    while (ancestor && ancestor !== document.documentElement) {
      const style = getComputedStyle(ancestor)
      const clipsX = style.overflowX !== 'visible'
      const clipsY = style.overflowY !== 'visible'
      if (clipsX || clipsY) {
        const ancestorRect = ancestor.getBoundingClientRect()
        if (clipsX) {
          const clipLeft = ancestorRect.left + ancestor.clientLeft
          const clipRight = clipLeft + ancestor.clientWidth
          if (
            (style.overflowX === 'hidden' || style.overflowX === 'clip') &&
            (rect.left < clipLeft - 0.5 || rect.right > clipRight + 0.5)
          ) {
            clippedByHiddenOrClip = true
          }
          left = Math.max(left, clipLeft)
          right = Math.min(right, clipRight)
        }
        if (clipsY) {
          const clipTop = ancestorRect.top + ancestor.clientTop
          const clipBottom = clipTop + ancestor.clientHeight
          top = Math.max(top, clipTop)
          bottom = Math.min(bottom, clipBottom)
        }
      }
      ancestor = ancestor.parentElement
    }
    return { left, right, top, bottom, clippedByHiddenOrClip }
  }

  const elements =
    root === document.body
      ? Array.from(root.querySelectorAll('*'))
      : [root, ...Array.from(root.querySelectorAll('*'))]

  for (const el of elements) {
    const style = getComputedStyle(el)
    if (
      style.display === 'none' ||
      style.visibility === 'hidden' ||
      style.visibility === 'collapse'
    ) {
      continue
    }
    if (el.closest(intentionalHorizontalScrollerSelector)) continue

    const rect = el.getBoundingClientRect()
    if (rect.width < 1 || rect.height < 1) continue

    const visible = clipBoundsByAncestors(el, rect)
    const isVisible = visible.left < visible.right - 0.5 && visible.top < visible.bottom - 0.5

    if (isVisible && (visible.left < -tolerance || visible.right > viewportWidth + tolerance)) {
      issues.push(
        `${describeElement(el)} visible bounds [${visible.left.toFixed(1)}, ${visible.right.toFixed(1)}] exceed viewport ${viewportWidth}`
      )
    }

    const overflowX = style.overflowX
    const isHorizontalScrollContainer =
      overflowX === 'auto' || overflowX === 'scroll' || overflowX === 'overlay'
    if (
      isVisible &&
      !visible.clippedByHiddenOrClip &&
      (isHorizontalScrollContainer || overflowX === 'visible') &&
      el.clientWidth > 0 &&
      el.scrollWidth > el.clientWidth + tolerance
    ) {
      issues.push(
        `${describeElement(el)} ${isHorizontalScrollContainer ? 'scrollable container ' : ''}scrollWidth ${el.scrollWidth} exceeds clientWidth ${el.clientWidth}`
      )
    }
  }

  return issues.slice(0, 25)
}

async function expectNoHorizontalOverflow(page: Page, contextLabel = 'page'): Promise<void> {
  await expect
    .poll(async () => page.evaluate(detectHorizontalOverflowIssues), {
      message: `${contextLabel} should not overflow horizontally at 390px`,
      timeout: 5000,
    })
    .toEqual([])
}

async function expectPrimaryControl(locator: Locator, label: string): Promise<void> {
  await expect(locator, `${label} should be visible`).toBeVisible()
  // Controls in the intentional horizontal scroller may start off-screen; scroll
  // them into view first and verify reachability within both viewport and scroller.
  const scroller = await locator.evaluate(el => {
    const rect = el.closest('[data-allows-horizontal-scroll="true"]')?.getBoundingClientRect()
    return rect ? { left: rect.left, right: rect.right } : null
  })
  if (scroller) await locator.scrollIntoViewIfNeeded()
  const box = await locator.boundingBox()
  expect(box, `${label} should have a layout box`).not.toBeNull()
  expect(box!.width, `${label} width`).toBeGreaterThanOrEqual(MIN_TOUCH_TARGET)
  expect(box!.height, `${label} height`).toBeGreaterThanOrEqual(MIN_TOUCH_TARGET)

  const viewport = locator.page().viewportSize()
  expect(viewport).not.toBeNull()
  const { x, y, width, height } = box!
  expect(x, `${label} left edge`).toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
  expect(y, `${label} top edge`).toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
  expect(x + width, `${label} right edge`).toBeLessThanOrEqual(viewport!.width + VIEWPORT_TOLERANCE)
  expect(y + height, `${label} bottom edge`).toBeLessThanOrEqual(
    viewport!.height + VIEWPORT_TOLERANCE
  )
  if (scroller) {
    expect(x, `${label} left edge in scroller`).toBeGreaterThanOrEqual(
      scroller.left - VIEWPORT_TOLERANCE
    )
    expect(x + width, `${label} right edge in scroller`).toBeLessThanOrEqual(
      scroller.right + VIEWPORT_TOLERANCE
    )
  }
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

test.describe('Mobile overflow detector self-check', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', CHROMIUM_ONLY)

  test('flags overflow inside vertical scroll containers and ignores clipped/intentional content', async ({
    page,
  }) => {
    await page.setContent(`
      <meta name="viewport" content="width=device-width, initial-scale=1.0" />
      <style>body { margin: 0; }</style>
      <div data-testid="app-shell" style="width: 390px; height: 844px; overflow: hidden;">
        <div id="vertical-scroller" style="height: 200px; overflow-y: auto; overflow-x: visible;">
          <div style="width: 500px; height: 20px; background: red;"></div>
        </div>
        <div id="clipper" style="width: 200px; overflow: hidden;">
          <div id="clipped" style="width: 500px; height: 20px; background: blue;"></div>
        </div>
        <div
          id="intentional"
          data-allows-horizontal-scroll="true"
          style="width: 200px; overflow-x: auto;"
        >
          <div style="width: 500px; height: 20px; background: green;"></div>
        </div>
      </div>
    `)

    expect(await page.evaluate(() => window.innerWidth)).toBe(390)
    const issues = await page.evaluate(detectHorizontalOverflowIssues)
    const report = issues.join('\n')
    expect(issues).toHaveLength(1)
    expect(report).toContain('#vertical-scroller')
    expect(report).not.toContain('#clipped')
    expect(report).not.toContain('#intentional')
  })
})

async function openMobileShell(page: Page, token: string): Promise<void> {
  await seedStoredToken(page, token)
  await page.goto('/')
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
  await waitForLiveHelpers(page)
  // Mobile starts without a channel selected (the channel sidebar is in the
  // drawer), so wait for the authenticated shell connection rather than the
  // message composer, which only appears after a channel is selected.
  await expect(page.locator('[title="Connection: connected"]')).toBeVisible({ timeout: 30000 })
}

test.describe('Mobile channel and composer baseline against the live backend', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', CHROMIUM_ONLY)
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test('channel view has no horizontal scroll, accessible names and 44px primary actions', async ({
    page,
  }) => {
    clearLiveRateLimits()
    const state = loadLiveState()
    await openMobileShell(page, state.admin.token)

    const channelItem = page.locator(`[data-channel-id="${state.channels.general.id}"]`)
    if (!(await channelItem.isVisible())) {
      await page.getByRole('button', { name: 'Toggle navigation menu' }).click()
    }
    await expect(channelItem).toBeVisible()
    await expectNoHorizontalOverflow(page, 'mobile navigation drawer open')

    // Mounting the drawer can auto-select the default channel (null -> general).
    // Wait for that selection to settle and verify it didn't close the drawer.
    await expect(page.locator('[aria-label="Breadcrumb"] [aria-current="location"]')).toContainText(
      state.channels.general.display_name || state.channels.general.name,
      { timeout: 15000 }
    )
    await expect(channelItem).toBeVisible()

    await selectLiveChannel(page, state.channels.general)
    await expect(channelItem).toBeHidden()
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

    const helpButton = page.getByRole('button', { name: 'Formatting help' })
    const composerControls: Array<[Locator, string]> = [
      [page.getByRole('button', { name: 'Attach file' }), 'Attach file'],
      [page.getByRole('button', { name: 'Insert emoji' }), 'Insert emoji'],
      [page.getByRole('button', { name: 'Toggle formatting toolbar' }), 'Formatting toggle'],
      [audioCall, 'Audio call'],
      [page.getByRole('button', { name: 'Bold' }), 'Bold formatting'],
      [page.getByRole('button', { name: 'Toggle markdown preview' }), 'Markdown preview toggle'],
      [helpButton, 'Formatting help'],
      [page.getByTestId('send-button'), 'Send message'],
    ]
    for (const [control, label] of composerControls) {
      await expectPrimaryControl(control, label)
    }

    const formattingHelp = page.getByTestId('formatting-help')
    await expect(helpButton).not.toHaveAttribute('aria-controls')
    await helpButton.click()
    await expect(helpButton).toHaveAttribute('aria-controls', 'formatting-help')
    await expect(formattingHelp).toBeVisible()
    await expectNoHorizontalOverflow(page, 'formatting help popover open')
    const helpBox = await formattingHelp.boundingBox()
    expect(helpBox, 'Formatting help should have a layout box').not.toBeNull()
    const viewport = page.viewportSize()!
    expect(helpBox!.x, 'Formatting help left edge').toBeGreaterThanOrEqual(-VIEWPORT_TOLERANCE)
    expect(helpBox!.x + helpBox!.width, 'Formatting help right edge').toBeLessThanOrEqual(
      viewport.width + VIEWPORT_TOLERANCE
    )
    await helpButton.click()
    await expect(formattingHelp).toBeHidden()
    await expect(helpButton).not.toHaveAttribute('aria-controls')

    const previewToggle = page.getByRole('button', { name: 'Toggle markdown preview' })
    await previewToggle.click()
    await expect(previewToggle).toHaveAttribute('aria-pressed', 'true')
    await expect(page.locator('.markdown-preview')).toBeVisible()
    await expectNoHorizontalOverflow(page, 'markdown preview open')
  })
})
