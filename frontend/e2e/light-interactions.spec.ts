import { expect, test, type Locator, type Page } from '@playwright/test'
import {
  clearLiveRateLimits,
  isLiveRun,
  loadLiveState,
  openLiveApp,
  selectLiveChannel,
  sendLiveMessage,
  uniqueMessage,
  type LiveState,
} from './support/live'

// 1x1 transparent PNG accepted by the backend's upload validation.
const ONE_PIXEL_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64'
)

let liveState: LiveState

function messageRow(page: Page, text: string): Locator {
  return page.locator('div.flex.items-start.group').filter({ hasText: text }).last()
}

async function sendMessageFromComposer(page: Page, text: string) {
  const input = page.locator('[aria-label="Message composer"]')
  await expect(input).toBeVisible({ timeout: 30000 })
  const channelId = liveState.channels.general.id
  const created = page.waitForResponse(
    response =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/channels/${channelId}/posts`),
    { timeout: 15000 }
  )
  await input.fill(text)
  await page.locator('[aria-label="Send message"]').click()
  const response = await created
  expect(response.ok(), `create-post failed with HTTP ${response.status()}`).toBe(true)
  const post = (await response.json()) as { id: string }
  await expect(messageRow(page, text)).toBeVisible({ timeout: 15000 })
  return post.id
}

async function openActions(page: Page, row: Locator) {
  await row.hover()
  await row.locator('button[title="More actions"]').click()
}

async function reloadGeneral(page: Page) {
  await page.reload()
  await expect(page.getByTestId('user-menu-trigger')).toBeVisible({ timeout: 30000 })
  await selectLiveChannel(page, liveState.channels.general)
}

test.describe('Light member interactions against the live backend', () => {
  test.skip(!isLiveRun(), 'requires the live stack; run scripts/e2e-live-stack.sh')

  test.beforeEach(async ({ page }) => {
    clearLiveRateLimits()
    liveState = loadLiveState()
    await openLiveApp(page, liveState.secondUser.token)
    await selectLiveChannel(page, liveState.channels.general)
  })

  test('member reacts and unreacts on a message', async ({ page }) => {
    const message = uniqueMessage('light react')
    const postId = await sendMessageFromComposer(page, message)
    const row = messageRow(page, message)

    await row.hover()
    const addReaction = page.waitForResponse(
      response =>
        response.request().method() === 'POST' &&
        response.url().endsWith(`/posts/${postId}/reactions`),
      { timeout: 15000 }
    )
    await row.locator('button[title="React with 👍"]').click()
    const addResponse = await addReaction
    expect(addResponse.ok()).toBe(true)

    const reactionButton = row.locator('button.rounded-full').filter({ hasText: '👍' })
    await expect(reactionButton).toContainText('1')
    await expect(reactionButton).toHaveClass(/bg-brand\/10/)

    await reloadGeneral(page)
    const reloadedRow = messageRow(page, message)
    const reloadedReaction = reloadedRow.locator('button.rounded-full').filter({ hasText: '👍' })
    await expect(reloadedReaction).toContainText('1')

    const removeReaction = page.waitForResponse(
      response =>
        response.request().method() === 'DELETE' &&
        response.url().includes(`/posts/${postId}/reactions/`),
      { timeout: 15000 }
    )
    await reloadedReaction.click()
    const removeResponse = await removeReaction
    expect(removeResponse.ok()).toBe(true)

    await expect(reloadedRow.locator('button.rounded-full').filter({ hasText: '👍' })).toHaveCount(
      0
    )
    await expect(page.locator('[data-testid="reaction-error"]')).toHaveCount(0)
  })

  test('member edits their own message', async ({ page }) => {
    const original = uniqueMessage('light edit before')
    const updated = uniqueMessage('light edit after')
    const postId = await sendMessageFromComposer(page, original)
    const row = messageRow(page, original)

    await openActions(page, row)
    await row.getByRole('button', { name: 'Edit message' }).click()
    const editor = page.locator('div.flex.items-start.group textarea')
    await expect(editor).toHaveValue(original)
    await editor.fill(updated)

    const updateRequest = page.waitForResponse(
      response =>
        response.request().method() === 'PUT' && response.url().endsWith(`/posts/${postId}`),
      { timeout: 15000 }
    )
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    const updateResponse = await updateRequest
    expect(updateResponse.ok()).toBe(true)

    await expect(page.locator('div.flex.items-start.group textarea')).toHaveCount(0)
    await expect(page.getByText(updated, { exact: true })).toBeVisible({ timeout: 15000 })
    const updatedRow = messageRow(page, updated)
    await expect(updatedRow.getByText('(edited)', { exact: true })).toBeVisible()

    await reloadGeneral(page)
    await expect(page.getByText(updated, { exact: true })).toBeVisible({ timeout: 15000 })
  })

  test('member deletes their own message', async ({ page }) => {
    const message = uniqueMessage('light delete')
    const postId = await sendMessageFromComposer(page, message)
    const row = messageRow(page, message)

    await openActions(page, row)
    page.once('dialog', dialog => dialog.accept())
    const deleteRequest = page.waitForResponse(
      response =>
        response.request().method() === 'DELETE' && response.url().endsWith(`/posts/${postId}`),
      { timeout: 15000 }
    )
    await row.getByRole('button', { name: 'Delete message' }).click()
    const deleteResponse = await deleteRequest
    expect(deleteResponse.ok()).toBe(true)

    await expect(page.getByText(message, { exact: true })).toHaveCount(0, { timeout: 15000 })
    await reloadGeneral(page)
    await expect(page.getByText(message, { exact: true })).toHaveCount(0)
  })

  test('member pins and unpins a message', async ({ page }) => {
    const message = uniqueMessage('light pin')
    const postId = await sendMessageFromComposer(page, message)
    const row = messageRow(page, message)

    await openActions(page, row)
    const pinRequest = page.waitForResponse(
      response =>
        response.request().method() === 'POST' && response.url().endsWith(`/posts/${postId}/pin`),
      { timeout: 15000 }
    )
    await row.getByRole('button', { name: 'Pin to channel' }).click()
    const pinResponse = await pinRequest
    expect(pinResponse.ok()).toBe(true)
    await expect(row.getByText('Pinned', { exact: true })).toBeVisible()

    await openActions(page, row)
    const unpinRequest = page.waitForResponse(
      response =>
        response.request().method() === 'DELETE' && response.url().endsWith(`/posts/${postId}/pin`),
      { timeout: 15000 }
    )
    await row.getByRole('button', { name: 'Unpin from channel' }).click()
    const unpinResponse = await unpinRequest
    expect(unpinResponse.ok()).toBe(true)
    await expect(row.getByText('Pinned', { exact: true })).toHaveCount(0)
  })

  test('member uploads an image and opens the image preview', async ({ page }) => {
    const marker = uniqueMessage('light image')
    const fileName = `light-preview-${Date.now()}.png`
    const channelId = liveState.channels.general.id

    const uploadRequest = page.waitForResponse(
      response =>
        response.request().method() === 'POST' &&
        /\/files(\?|$)/.test(new URL(response.url()).pathname + new URL(response.url()).search),
      { timeout: 30000 }
    )
    const [fileChooser] = await Promise.all([
      page.waitForEvent('filechooser'),
      page.click('[aria-label="Attach file"]'),
    ])
    await fileChooser.setFiles({
      name: fileName,
      mimeType: 'image/png',
      buffer: ONE_PIXEL_PNG,
    })
    const uploadResponse = await uploadRequest
    expect(uploadResponse.ok()).toBe(true)
    const uploaded = (await uploadResponse.json()) as { id: string }
    await expect(page.locator('[aria-label="Send message"]')).toBeEnabled({ timeout: 15000 })

    const input = page.locator('[aria-label="Message composer"]')
    const created = page.waitForResponse(
      response =>
        response.request().method() === 'POST' &&
        response.url().endsWith(`/channels/${channelId}/posts`),
      { timeout: 15000 }
    )
    await input.fill(marker)
    await page.locator('[aria-label="Send message"]').click()
    const createResponse = await created
    expect(createResponse.ok()).toBe(true)
    expect(createResponse.request().postDataJSON()).toMatchObject({
      channel_id: channelId,
      message: marker,
      file_ids: [uploaded.id],
    })

    const row = messageRow(page, marker)
    await expect(row).toBeVisible({ timeout: 15000 })
    await expect(row.getByAltText(fileName)).toBeVisible({ timeout: 15000 })
    await row.getByText(fileName, { exact: true }).click()
    await expect(page.getByText('1 of 1', { exact: true })).toBeVisible({ timeout: 15000 })
    await page.locator('button[title="Close"]').click()
    await expect(page.getByText('1 of 1', { exact: true })).toHaveCount(0)
  })

  test('denies pin and unpin to a non-member at the API boundary', async ({ request }) => {
    const adminHeaders = { Authorization: `Bearer ${liveState.admin.token}` }
    const channelsResponse = await request.get(
      `${liveState.apiBase}/channels?team_id=${liveState.team.id}`,
      { headers: adminHeaders }
    )
    expect(channelsResponse.ok()).toBe(true)
    const channels = (await channelsResponse.json()) as Array<{ id: string; name: string }>
    const channelName = 'light-pin-boundary'
    let channel = channels.find(item => item.name === channelName)
    if (!channel) {
      const createChannel = await request.post(`${liveState.apiBase}/channels`, {
        headers: adminHeaders,
        data: {
          team_id: liveState.team.id,
          name: channelName,
          display_name: 'Light Pin Boundary',
          channel_type: 'public',
        },
      })
      expect(createChannel.ok()).toBe(true)
      channel = (await createChannel.json()) as { id: string; name: string }
    }

    const post = await sendLiveMessage(
      liveState.admin,
      channel.id,
      uniqueMessage('light pin boundary')
    )
    const nonMemberHeaders = { Authorization: `Bearer ${liveState.secondUser.token}` }
    const pinResponse = await request.post(`${liveState.apiBase}/posts/${post.id}/pin`, {
      headers: nonMemberHeaders,
    })
    expect(pinResponse.status()).toBe(403)
    const unpinResponse = await request.delete(`${liveState.apiBase}/posts/${post.id}/pin`, {
      headers: nonMemberHeaders,
    })
    expect(unpinResponse.status()).toBe(403)

    const cleanup = await request.delete(`${liveState.apiBase}/posts/${post.id}`, {
      headers: adminHeaders,
    })
    expect(cleanup.ok()).toBe(true)
  })
})
