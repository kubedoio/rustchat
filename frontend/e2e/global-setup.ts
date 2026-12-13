import { request, type APIRequestContext, type FullConfig } from '@playwright/test'
import { chmod, mkdir, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { liveStatePath, type LiveChannel, type LiveState, type LiveUser } from './support/live'

const API_ORIGIN = (process.env.E2E_API_URL || 'http://127.0.0.1:18080/api/v1').replace(
  /\/api\/v1\/?$/,
  ''
)
const API_BASE = `${API_ORIGIN}/api/v1`

interface LoginResponse {
  token: string
  user: {
    id: string
    username: string
    email: string
    display_name?: string
    role: string
  }
}

async function expectOk(response: Awaited<ReturnType<APIRequestContext['get']>>, label: string) {
  if (response.ok()) {
    return response
  }
  const body = await response.text().catch(() => '')
  throw new Error(`${label} failed: HTTP ${response.status()} ${body}`)
}

async function login(
  api: APIRequestContext,
  email: string,
  password: string
): Promise<LoginResponse> {
  const response = await api.post('/api/v1/auth/login', { data: { email, password } })
  await expectOk(response, `login ${email}`)
  return (await response.json()) as LoginResponse
}

async function registerOrLogin(
  api: APIRequestContext,
  input: { username: string; email: string; password: string; displayName: string },
  adminToken: string
): Promise<LoginResponse> {
  const registration = await api.post('/api/v1/auth/register', {
    headers: { Authorization: `Bearer ${adminToken}` },
    data: {
      username: input.username,
      email: input.email,
      password: input.password,
      display_name: input.displayName,
    },
  })

  if (registration.ok()) {
    // Registration returns a token, but log in through the same endpoint the
    // UI uses so the harness never depends on the registration response shape.
    return login(api, input.email, input.password)
  }

  if (registration.status() === 409) {
    return login(api, input.email, input.password)
  }

  await expectOk(registration, `register ${input.username}`)
  throw new Error('unreachable')
}

async function seedTeam(
  api: APIRequestContext,
  token: string,
  teamName: string
): Promise<{ id: string; name: string; display_name: string }> {
  const headers = { Authorization: `Bearer ${token}` }
  const teamsResponse = await api.get('/api/v1/teams', { headers })
  await expectOk(teamsResponse, 'list teams')
  const teams = (await teamsResponse.json()) as Array<{
    id: string
    name: string
    display_name: string
  }>

  const existing = teams.find(team => team.name === teamName)
  if (existing) {
    return existing
  }

  const createResponse = await api.post('/api/v1/teams', {
    headers,
    data: {
      name: teamName,
      display_name: 'E2E Workspace',
      description: 'Deterministic team for the live Playwright suite',
    },
  })
  await expectOk(createResponse, 'create team')
  return (await createResponse.json()) as { id: string; name: string; display_name: string }
}

async function ensureChannel(
  api: APIRequestContext,
  token: string,
  teamId: string,
  name: string,
  displayName: string
): Promise<LiveChannel> {
  const headers = { Authorization: `Bearer ${token}` }
  const listResponse = await api.get(`/api/v1/channels?team_id=${teamId}`, { headers })
  await expectOk(listResponse, 'list channels')
  const channels = (await listResponse.json()) as LiveChannel[]

  const existing = channels.find(channel => channel.name === name)
  if (existing) {
    return existing
  }

  const createResponse = await api.post('/api/v1/channels', {
    headers,
    data: {
      team_id: teamId,
      name,
      display_name: displayName,
      channel_type: 'public',
    },
  })
  await expectOk(createResponse, `create channel ${name}`)
  return (await createResponse.json()) as LiveChannel
}

async function ensureDirectChannel(
  api: APIRequestContext,
  token: string,
  teamId: string,
  targetUserId: string
): Promise<LiveChannel> {
  const response = await api.post('/api/v1/channels', {
    headers: { Authorization: `Bearer ${token}` },
    data: {
      team_id: teamId,
      name: '',
      display_name: '',
      channel_type: 'direct',
      target_user_id: targetUserId,
    },
  })
  await expectOk(response, 'create direct channel')
  return (await response.json()) as LiveChannel
}

async function ensureDisplayName(
  api: APIRequestContext,
  token: string,
  userId: string,
  displayName: string
) {
  const response = await api.put(`/api/v1/users/${userId}`, {
    headers: { Authorization: `Bearer ${token}` },
    data: { display_name: displayName },
  })
  await expectOk(response, `set display name for ${userId}`)
}

async function ensureTeamMember(
  api: APIRequestContext,
  token: string,
  teamId: string,
  userId: string
) {
  const headers = { Authorization: `Bearer ${token}` }
  const membersResponse = await api.get(`/api/v1/teams/${teamId}/members`, { headers })
  await expectOk(membersResponse, 'list team members')
  const members = (await membersResponse.json()) as Array<{ user_id: string }>
  if (members.some(member => member.user_id === userId)) {
    return
  }

  const response = await api.post(`/api/v1/teams/${teamId}/members`, {
    headers,
    data: { user_id: userId, role: 'member' },
  })
  await expectOk(response, 'add team member')
}

async function ensureChannelMember(
  api: APIRequestContext,
  token: string,
  channelId: string,
  userId: string
) {
  const headers = { Authorization: `Bearer ${token}` }
  const membersResponse = await api.get(`/api/v1/channels/${channelId}/members`, { headers })
  await expectOk(membersResponse, 'list channel members')
  const members = (await membersResponse.json()) as Array<{ user_id: string }>
  if (members.some(member => member.user_id === userId)) {
    return
  }

  const response = await api.post(`/api/v1/channels/${channelId}/members`, {
    headers,
    data: { user_id: userId, role: 'member' },
  })
  await expectOk(response, 'add channel member')
}

/**
 * Seed the live stack through public HTTP endpoints only.
 *
 * The admin is created by the backend bootstrap (`RUSTCHAT_ADMIN_USER`).
 * Everything else -- the second user, the team and both channels -- is
 * created with the same API the frontend uses, so the suite never depends on
 * direct database writes or hardcoded IDs.
 */
export default async function globalSetup(_config: FullConfig) {
  if (process.env.PLAYWRIGHT_LIVE !== '1') {
    return
  }

  const adminEmail = process.env.E2E_ADMIN_EMAIL
  const adminPassword = process.env.E2E_ADMIN_PASSWORD
  const userEmail = process.env.E2E_USER_EMAIL
  const userPassword = process.env.E2E_USER_PASSWORD
  const jwtSecret = process.env.E2E_JWT_SECRET

  if (!adminEmail || !adminPassword || !userEmail || !userPassword || !jwtSecret) {
    throw new Error(
      'live E2E env is incomplete: set E2E_ADMIN_EMAIL, E2E_ADMIN_PASSWORD, E2E_USER_EMAIL, E2E_USER_PASSWORD and E2E_JWT_SECRET'
    )
  }

  const api = await request.newContext({ baseURL: API_ORIGIN })
  try {
    const adminLogin = await login(api, adminEmail, adminPassword)
    const admin: LiveUser = {
      id: adminLogin.user.id,
      username: adminLogin.user.username,
      email: adminLogin.user.email,
      displayName: adminLogin.user.display_name || adminLogin.user.username,
      role: adminLogin.user.role,
      token: adminLogin.token,
    }

    const secondLogin = await registerOrLogin(
      api,
      {
        username: 'adam',
        email: userEmail,
        password: userPassword,
        displayName: 'Adam Builder',
      },
      admin.token
    )
    const secondUser: LiveUser = {
      id: secondLogin.user.id,
      username: secondLogin.user.username,
      email: secondLogin.user.email,
      displayName: 'Adam Builder',
      role: secondLogin.user.role,
      token: secondLogin.token,
    }

    // Keep the parity snapshots stable when the second user already exists from
    // a previous run (registration only sets the display name on first create).
    await ensureDisplayName(api, admin.token, secondUser.id, secondUser.displayName)

    const team = await seedTeam(api, admin.token, process.env.E2E_TEAM_NAME || 'e2e-workspace')
    const general = await ensureChannel(
      api,
      admin.token,
      team.id,
      process.env.E2E_CHANNEL_GENERAL || 'general',
      'general'
    )
    const random = await ensureChannel(
      api,
      admin.token,
      team.id,
      process.env.E2E_CHANNEL_RANDOM || 'random',
      'random'
    )

    await ensureTeamMember(api, admin.token, team.id, secondUser.id)
    await ensureChannelMember(api, admin.token, general.id, secondUser.id)
    await ensureChannelMember(api, admin.token, random.id, secondUser.id)
    // The direct-channel create endpoint is idempotent: it returns the existing
    // DM (and re-adds both members) when the pair already has one.
    const dm = await ensureDirectChannel(api, admin.token, team.id, secondUser.id)

    const state: LiveState = {
      apiBase: API_BASE,
      wsBase: process.env.VITE_WS_URL || 'ws://127.0.0.1:18080',
      admin,
      secondUser,
      team,
      channels: { general, random },
      dm,
    }

    const statePath = liveStatePath()
    await mkdir(path.dirname(statePath), { recursive: true })
    await writeFile(statePath, `${JSON.stringify(state, null, 2)}\n`, 'utf8')
    await chmod(statePath, 0o600)
  } finally {
    await api.dispose()
  }
}
