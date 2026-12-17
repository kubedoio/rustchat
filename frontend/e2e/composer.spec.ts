import { expect, test, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  isPostResponseFor,
  livePostCount,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
  tapLiveWebSocket,
  uniqueMessage,
  type LiveState,
} from './support/live'

// 1x1 transparent PNG. The backend validates upload magic bytes, so the drag
// and drop test must send a real image rather than arbitrary text bytes.
const ONE_PIXEL_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64'
)

let liveState: LiveState
let liveSocket: Awaited<ReturnType<typeof tapLiveWebSocket>>

async function composer(page: Page) {
  const input = page.locator('[aria-label="Message composer"]')
  await expect(input).toBeVisible({ timeout: 30000 })
  return input
}

test.describe('Mattermost Composer against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    liveSocket = await tapLiveWebSocket(page)
    await openLiveApp(page, liveState.admin.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('sends a message on Enter and persists it across a reload', async ({ page }) => {
    const input = await composer(page)
    const message = uniqueMessage('live enter')
    const channelId = liveState.channels.general.id

    // The composer shows the message optimistically, before the server has stored
    // it. Reloading as soon as the input clears aborts the in-flight create-post
    // request, so the message never exists server-side and disappears after the
    // reload. Wait for the channel-post acknowledgement before reloading.
    const postCreated = page.waitForResponse(
      response =>
        response.request().method() === 'POST' &&
        response.url().endsWith(`/channels/${channelId}/posts`),
      { timeout: 15000 }
    )

    await input.fill(message)
    await input.press('Enter')
    const response = await postCreated
    expect(response.ok(), `create-post failed with HTTP ${response.status()}`).toBe(true)

    await expect(page.getByText(message, { exact: true })).toBeVisible({ timeout: 15000 })
    await expect(input).toHaveValue('')
    // The 2xx response above proves the server stored the post. "Sending..."
    // clears when the optimistic row leaves that state (either delivered or
    // failed), so wait for it to disappear before reloading.
    await expect(page.getByText('Sending...', { exact: true })).toHaveCount(0, { timeout: 15000 })

    await page.reload()
    await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
    await selectLiveChannel(page, liveState.channels.general)
    await expect(page.getByText(message, { exact: true })).toBeVisible({ timeout: 15000 })
  })

  test('retries a failed send and persists exactly one post', async ({ page }) => {
    const input = await composer(page)
    const message = uniqueMessage('live retry')
    const channelId = liveState.channels.general.id
    const postPattern = `**/channels/${channelId}/posts`
    let firstClientId = ''
    await page.route(postPattern, async route => {
      if (route.request().method() !== 'POST') return route.continue()
      const body = route.request().postDataJSON() as { client_msg_id?: string } | null
      firstClientId = body?.client_msg_id ?? ''
      const committed = await route.fetch()
      expect(committed.ok(), `first POST failed with HTTP ${committed.status()}`).toBe(true)
      await route.fulfill({
        status: 503,
        contentType: 'application/json',
        body: JSON.stringify({ message: 'forced retry after commit' }),
      })
    })
    liveSocket.setDropMessage(message)
    try {
      await input.fill(message)
      await input.press('Enter')
      const row = page.locator('[data-message-id]', { hasText: message })
      await expect(row.getByTestId('message-status-failed')).toBeVisible({ timeout: 15000 })
      await expect(row.getByTestId('message-retry-button')).toBeVisible()
      await expect.poll(liveSocket.dropped, { timeout: 15000 }).toBe(true)
      await expect
        .poll(() => livePostCount(liveState.admin, channelId, message), { timeout: 15000 })
        .toBe(1)
      const retry = page.waitForResponse(r => isPostResponseFor(r, message))
      liveSocket.setDropMessage(null)
      await page.unroute(postPattern)
      await row.getByTestId('message-retry-button').click()
      const retryResponse = await retry
      expect(retryResponse.ok(), `retry POST failed with HTTP ${retryResponse.status()}`).toBe(true)
      const retryBody = retryResponse.request().postDataJSON() as { client_msg_id?: string } | null
      await expect(row.getByTestId('message-status-failed')).toHaveCount(0, { timeout: 15000 })
      await expect(page.getByText('Sending...', { exact: true })).toHaveCount(0, {
        timeout: 15000,
      })
      await expect(row).toHaveCount(1, { timeout: 15000 })
      await expect
        .poll(() => livePostCount(liveState.admin, channelId, message), { timeout: 15000 })
        .toBe(1)
      expect(firstClientId).toBeTruthy()
      expect(retryBody?.client_msg_id).toBe(firstClientId)
    } finally {
      liveSocket.setDropMessage(null)
    }
  })

  test('inserts a newline on Shift+Enter', async ({ page }) => {
    const input = await composer(page)

    await input.fill('Line 1')
    await input.press('Shift+Enter')
    await input.type('Line 2')

    await expect(input).toHaveValue('Line 1\nLine 2')
  })

  test('bold formatting via toolbar', async ({ page }) => {
    const input = await composer(page)

    await input.fill('bold text')
    await input.selectText()
    await page.click('[aria-label="Bold"]')

    await expect(input).toHaveValue('**bold text**')
  })

  test('bold formatting via keyboard shortcut', async ({ page }) => {
    const input = await composer(page)

    await input.fill('bold text')
    await input.selectText()
    await input.press('Control+b')

    await expect(input).toHaveValue('**bold text**')
  })

  test('italic formatting', async ({ page }) => {
    const input = await composer(page)

    await input.fill('italic text')
    await input.selectText()
    await page.click('[aria-label="Italic"]')

    await expect(input).toHaveValue('*italic text*')
  })

  test('link insertion', async ({ page }) => {
    const input = await composer(page)

    await input.fill('click here')
    await input.selectText()
    await page.click('[aria-label="Link"]')

    await expect(input).toHaveValue('[click here](url)')
  })

  test('emoji autocomplete with colon', async ({ page }) => {
    const input = await composer(page)

    await input.type(':smi')

    await expect(page.locator('text=Emoji matching')).toBeVisible()
    await expect(page.locator('text=:smile:')).toBeVisible()

    await page.click('text=:smile:')

    await expect(input).toHaveValue(':smile: ')
  })

  test('mention autocomplete with @', async ({ page }) => {
    const input = await composer(page)

    await input.type('@ad')

    await expect(page.locator('text=Channel Members')).toBeVisible()
    await expect(page.getByRole('button', { name: /adam/i })).toBeVisible()

    await input.press('Enter')

    const value = await input.inputValue()
    expect(value).toMatch(/^@\w+/)
  })

  test('file attachment via click uploads to real storage', async ({ page }) => {
    const [fileChooser] = await Promise.all([
      page.waitForEvent('filechooser'),
      page.click('[aria-label="Attach file"]'),
    ])

    await fileChooser.setFiles({
      name: 'test.txt',
      mimeType: 'text/plain',
      buffer: Buffer.from('test content'),
    })

    await expect(page.locator('text=test.txt')).toBeVisible({ timeout: 30000 })
  })

  test('file attachment via drag and drop uploads to real storage', async ({ page }) => {
    const dataTransfer = await page.evaluateHandle((pngBase64: string) => {
      const bytes = Uint8Array.from(atob(pngBase64), char => char.charCodeAt(0))
      const transfer = new DataTransfer()
      transfer.items.add(new File([bytes], 'dragged-image.png', { type: 'image/png' }))
      return transfer
    }, ONE_PIXEL_PNG.toString('base64'))

    await page.locator('[aria-label="Message composer"]').dispatchEvent('drop', { dataTransfer })

    await expect(page.locator('text=dragged-image.png')).toBeVisible({ timeout: 30000 })
  })

  test('keeps drafts when switching channels', async ({ page }) => {
    const input = await composer(page)

    await input.fill('Draft message')

    await selectLiveChannel(page, liveState.channels.random)
    await selectLiveChannel(page, liveState.channels.general)

    await expect(input).toHaveValue('Draft message')
  })

  test('disables the send button when empty', async ({ page }) => {
    const sendButton = page.locator('[aria-label="Send message"]')

    await expect(sendButton).toBeDisabled()

    await page.fill('[aria-label="Message composer"]', 'test')

    await expect(sendButton).toBeEnabled()
  })

  test('toggles the formatting toolbar', async ({ page }) => {
    const toggleButton = page.locator('[aria-label="Toggle formatting toolbar"]')
    const toolbar = page.locator('.bg-bg-surface-2\\/50')

    await expect(toolbar).toBeVisible()

    await toggleButton.click()
    await expect(toolbar).not.toBeVisible()

    await toggleButton.click()
    await expect(toolbar).toBeVisible()
  })

  test('shows keyboard shortcut help', async ({ page }) => {
    await expect(page.locator('text=to send')).toBeVisible()
    await expect(page.locator('text=newline')).toBeVisible()
  })

  test('closes the emoji picker on Escape', async ({ page }) => {
    await page.click('[aria-label="Insert emoji"]')

    const emojiPickerSearch = page.locator('input[placeholder="Search emoji..."]')
    await expect(emojiPickerSearch).toBeVisible()

    await page.keyboard.press('Escape')

    await expect(emojiPickerSearch).not.toBeVisible()
  })

  test('broadcasts a typing indicator over the real websocket', async ({ page, browser }) => {
    const baseURL = process.env.PLAYWRIGHT_BASE_URL || 'http://127.0.0.1:4173'
    const adamContext = await browser.newContext({ baseURL })
    const adamPage = await adamContext.newPage()

    try {
      await openLiveApp(adamPage, liveState.secondUser.token)
      await selectLiveChannel(adamPage, liveState.channels.general)

      const input = await composer(page)
      await input.type('typing...')

      await expect(adamPage.getByText(/is typing\.\.\./)).toBeVisible({ timeout: 15000 })
    } finally {
      await adamContext.close()
    }
  })
})
