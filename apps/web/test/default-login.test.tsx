// @vitest-environment jsdom
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { ActionDialog } from '../src/ActionDialog'
import { DefaultLoginLink } from '../src/DefaultLogin'
import { QuotaPanel } from '../src/QuotaPanel'
import { apiClient } from '../src/api'
import { discover, type Capability, type Host, type Plugin, type Request, type Snapshot } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import type { QuotaTarget, Sample } from '../src/quota'

const home: Host = { id: 'home', name: 'Studio', role: 'standalone', online: true, last_seen: 1 }
const peer: Host = { ...home, id: 'peer', role: 'node' }
const pool = 'native:' + 'd'.repeat(64)
const secret = 'private-workspace-fixture'
const identity = {
  app: 'codex', instance: 'default', source: 'daemon', mode: 'native', warnings: [],
}
const confirmed = {
  ...identity, status: 'authenticated', authenticated: true, workspace_id: secret,
  quota: { status: 'ready', pool_ref: pool, verified_default: true },
}
const expired = { ...identity, status: 'signed_out', authenticated: false, quota: { status: 'auth_expired' } }

function plugin(id: string, app: string, ids: string[]): Plugin {
  return {
    enabled: true, builtin: true, status: 'ready',
    manifest: {
      id, name: id, version: '1', protocol: 1, description: '', apps: app ? [app] : [],
      instances: id === 'codex' ? ['default', 'desktop'] : ['default'], requires: [], permissions: [],
      capabilities: ids.map((id): Capability => ({
        id, title: id, version: 1, description: '', resource: '', effect: 'read', presentation: '',
        visibility: id.startsWith('account.verify') ? 'local' : 'public',
        input_schema: {
          properties: id === 'account.login' || id === 'account.verify'
            ? { account_id: { type: 'string' }, account_revision: { type: 'integer' } }
            : {},
        }, output_schema: {},
      })),
    },
  }
}

function setup({
  node = home, app = 'codex', legacy = false, builtin = true,
  targets, history = [], input, desktop = false, waitForVerify,
}: {
  node?: Host; app?: string; legacy?: boolean; builtin?: boolean; targets?: QuotaTarget[]
  history?: Sample[]; input?: Request['input']; desktop?: boolean; waitForVerify?: Promise<void>
} = {}) {
  const native = plugin(app === 'agy' ? 'antigravity' : app, app, ['account.login', 'account.verify', ...(legacy ? [] : ['account.verify_default'])])
  native.builtin = builtin
  const snapshot: Snapshot = {
    node, nodes: [home, peer], bindings: [], supports_expected_plugin: true,
    plugins: [native, plugin('quota', app, ['quota.targets']), plugin('telemetry', '', ['telemetry.quota_status'])],
  }
  const found = discover(snapshot, home.id === node.id)
  const proof = found.actions.find((a) => a.capability.id === 'account.verify_default')
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const calls: { capability: string; input: unknown }[] = []
  let result: unknown = confirmed
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    if (body.capability === 'account.verify' && waitForVerify) await waitForVerify
    const results: Record<string, unknown> = {
      'account.verify_default': result,
      'account.login': {
        app, status: 'action_required', command: app === 'agy' ? 'agy' : 'codex login', scope: 'current_login',
      },
      'account.verify': body.input.account_id ? {
        app, status: 'verified', instance: 'default', scope: 'managed_cli', ...body.input,
        verified: true, login_status: 'authenticated', message: '受管目录与客户端一致。',
      } : {
        app, status: 'authenticated', instance: 'default', scope: 'current_login',
        verified: false, login_status: 'authenticated', message: '默认客户端已登录。',
      },
      'quota.targets': { targets },
      'telemetry.quota_status': {
        items: history, total: history.length, has_more: false, pools: 1, measured_pools: 0, balances: [],
      },
    }
    if (!Object.hasOwn(results, body.capability)) throw new Error('Unexpected request')
    return Response.json({ status: 'ok', result: results[body.capability] })
  })
  const api = apiClient('temporary', vi.fn())
  const launch = vi.fn()
  function HostView() {
    const [request, setRequest] = useState<Request | undefined>(() => proof && (input || desktop)
      ? { action: desktop ? { ...proof, instance: 'desktop' } : proof, input }
      : undefined)
    return (
      <Workspace.Provider value={{
        api, local: home, snapshot, nodes: snapshot.nodes, ...found, switchTo: vi.fn(),
        launch: (request) => { launch(request); setRequest(request) },
      }}>
        {targets
          ? <QuotaPanel app={app} source="" accountNode={home.id} filter={{}} apply={vi.fn()} history={[]} />
          : <DefaultLoginLink />}
        {request && <ActionDialog request={request} onClose={() => setRequest(undefined)} />}
      </Workspace.Provider>
    )
  }
  render(<QueryClientProvider client={client}><HostView /></QueryClientProvider>)
  return {
    calls, launch, client, found, user: userEvent.setup(),
    respond: (value: unknown) => { result = value },
  }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  localStorage.clear()
})

const button = (name: string) => screen.getByRole('button', { name })

it('sends only the local boolean contract after an explicit click and renders no workspace data', async () => {
  const { user, calls, client, found, respond } = setup()
  expect(found.actions.filter((a) => a.capability.id === 'account.verify_default')).toHaveLength(1)
  await user.click(button('核实默认工作区'))
  expect(calls).toEqual([])
  expect(screen.queryByRole('textbox')).toBeNull()
  await user.click(button('开始核实'))
  await screen.findByText('已验证')
  expect(calls).toEqual([{
    node: home.id, app: 'codex', instance: 'default', capability: 'account.verify_default',
    expected_plugin: 'codex', input: { quota: true, verify_default: true },
  }])
  expect(screen.getByText(/不能确认上游授权仍有效/)).toBeTruthy()
  expect(screen.getByText(/本机核实时间/)).toBeTruthy()
  for (const marker of [secret, pool]) {
    expect(document.body.textContent).not.toContain(marker)
    expect(JSON.stringify(client.getQueryCache().getAll())).not.toContain(marker)
  }
  expect(localStorage.length).toBe(0)
  respond({ ...identity, status: 'unknown', quota: { status: 'binding_changed' } })
  await user.click(button('再次核实'))
  await screen.findByText(/核实时发现账号/)
  expect(screen.queryByText('已验证')).toBeNull()
})

it('keeps expired authorization, official sign-in and verified workspaces distinct', async () => {
  const { user, calls, respond } = setup()
  respond(expired)
  await user.click(button('核实默认工作区'))
  await user.click(button('开始核实'))
  await screen.findByText('授权过期')
  await user.click(button('默认登录指引'))
  expect(calls).toHaveLength(1)
  await user.click(button('查询'))
  await screen.findByText('codex login')
  await user.click(button('我已完成，核实登录'))
  await screen.findByText('默认客户端已登录。')
  expect(screen.queryByText('已验证')).toBeNull()
  await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: '核实默认工作区' }))
  expect(calls.map((c) => c.capability)).toEqual(['account.verify_default', 'account.login', 'account.verify'])
  expect(calls.slice(1).map((c) => c.input)).toEqual([{}, {}])
  respond(confirmed)
  await user.click(button('开始核实'))
  await screen.findByText('已验证')
})

it.each([
  { ...confirmed, instance: 'desktop' },
  { ...confirmed, account_id: 'unexpected' },
  { ...confirmed, warnings: ['file_runtime_account_mismatch'] },
  { ...confirmed, quota: { status: 'ready', pool_ref: pool } },
  { ...confirmed, quota: { ...confirmed.quota, pool_ref: secret } },
  { ...confirmed, quota: { ...confirmed.quota, verified_default: 'true' } },
  { ...expired, quota: confirmed.quota },
])('withholds confirmation on inconsistent evidence %#', async (invalid) => {
  const { user, respond } = setup()
  respond(invalid)
  await user.click(button('核实默认工作区'))
  await user.click(button('开始核实'))
  await screen.findByText('未能核实')
  expect(screen.queryByText('已验证')).toBeNull()
  expect(document.body.textContent).not.toContain(secret)
  expect(document.body.textContent).not.toContain(pool)
})

it.each([
  { node: peer }, { node: { ...home, online: false } }, { app: 'agy' }, { builtin: false }, { legacy: true },
])('does not offer a local default check for incompatible targets %#', (options) => {
  const { calls } = setup(options)
  expect(screen.queryByRole('button', { name: '核实默认工作区' })).toBeNull()
  expect(calls).toEqual([])
})

it.each([
  { desktop: true },
  { input: { account_id: 'managed' } },
  { input: { quota: 'true', verify_default: 'true' } },
  { input: { quota: true, verify_default: true, account_id: 'managed' } },
])(
  'does not reinterpret an explicitly scoped request as the default login %#',
  (options) => {
    const { calls } = setup(options)
    expect(screen.getByText(/请在目标机器上/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: '开始核实' })).toBeNull()
    expect(calls).toEqual([])
  },
)

it('accepts the same exact booleans from a fixed request without running it automatically', async () => {
  const input = { quota: true, verify_default: true }
  const { user, calls } = setup({ input })
  expect(calls).toEqual([])
  await user.click(button('开始核实'))
  await screen.findByText('已验证')
  expect(calls[0].input).toEqual(input)
})

const account = 'addf0210-7851-41ec-b41a-ebf28a53a04f'
const provider = 'e02c7b5f-d87f-4123-a659-be9b3ef671cc'
const current: QuotaTarget = {
  app: 'codex', node: home.id, id: 'native:current', revision: 'a'.repeat(64),
  status: 'auth_expired', login_status: 'signed_out', kind: 'native', custody: 'local',
  capability: 'quota.native', available: false,
}
const managed = { ...current, id: 'account:' + account, account_ref: account }
const routed = { ...managed, id: 'provider:' + provider, provider_ref: provider }

it.each([
  [current, '默认登录指引', undefined],
  [{ ...current, app: 'agy' }, '默认登录指引', undefined],
  [managed, '受管登录指引', { account_id: account }],
  [routed, '受管登录指引', { account_id: account }],
] as const)('opens only the matching official guide for live native target %#', async (target, name, input) => {
  const { launch, user, calls } = setup({ app: target.app, targets: [target] })
  await user.click(await screen.findByRole('button', { name }))
  expect(launch).toHaveBeenCalledWith({
    action: expect.objectContaining({
      app: target.app, instance: 'default', plugin: target.app === 'agy' ? 'antigravity' : target.app,
      capability: expect.objectContaining({ id: 'account.login', effect: 'read' }),
    }),
    fixed: true, input,
  })
  expect(calls.every((c) => ['quota.targets', 'telemetry.quota_status'].includes(c.capability))).toBe(true)
  await user.click(button('查询'))
  expect(calls.at(-1)).toMatchObject({ capability: 'account.login', input: input ?? {} })
})

it.each([
  { ...managed, account_ref: undefined },
  { ...managed, account_ref: provider },
  { ...routed, provider_ref: undefined },
  { ...routed, account_ref: undefined },
  { ...current, account_ref: account },
  { ...current, custody: 'hub' },
  { ...routed, kind: 'balance', capability: 'quota.balance' },
  { ...current, node: peer.id },
] as const)('does not route a broken, assigned, remote or third-party reference to login %#', async (target) => {
  const { launch } = setup({ node: target.node === peer.id ? peer : home, targets: [target] })
  await screen.findByText('授权过期')
  expect(screen.queryByRole('button', { name: /登录指引/ })).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it('never derives a login action from history, even for the same target revision', async () => {
  const { launch } = setup({
    targets: [{ ...current, available: true, status: 'ready', login_status: 'authenticated' }],
    history: [{
      node: home.id, app: current.app, provider: 'native', status: 'auth_expired',
      target_v2: { id: current.id, revision: current.revision }, metrics: [], at: 1718000000,
    }],
  })
  await screen.findByText('授权过期')
  await screen.findByText('就绪')
  expect(screen.queryByRole('button', { name: /登录指引/ })).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it.each([managed, routed])('rechecks the exact managed login revision of an expired target %#', async (target) => {
  const { calls, user } = setup({ targets: [{ ...target, account_revision: 7 }] })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  expect(screen.getByText(/不能证明上游授权已恢复/)).toBeTruthy()
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
  await user.click(button('开始核实'))
  await screen.findByText('受管目录与客户端一致。')
  expect(calls.filter((c) => c.capability === 'account.verify')).toEqual([{
    node: home.id, instance: 'default', app: 'codex', expected_plugin: 'codex', capability: 'account.verify',
    input: { account_id: account, account_revision: 7 },
  }])
  expect(calls.filter((c) => c.capability === 'quota.targets')).toHaveLength(2)
  expect(calls.filter((c) => c.capability === 'telemetry.quota_status')).toHaveLength(1)
  expect(calls.every((c) => ['account.verify', 'quota.targets', 'telemetry.quota_status'].includes(c.capability))).toBe(true)
})

it('keeps the managed guide but never defaults when an older directory lacks a revision', async () => {
  setup({ targets: [managed] })
  await screen.findByText('受管登录指引')
  expect(screen.queryByText('复核本机登录')).toBeNull()
  expect(screen.queryByText('默认登录指引')).toBeNull()
})

const ready = { ...current, pool_ref: pool, status: 'ready', available: true, login_status: 'authenticated' }
const observed: Sample = {
  node: home.id, app: 'codex', provider: 'native', at: 0, status: 'auth_expired', metrics: [],
  target_v2: { id: current.id, revision: current.revision, pool_ref: pool },
}

const recent = () => [{ ...observed, at: Math.floor(Date.now() / 1000) - 10 }]
function refreshDirectory(client: QueryClient, ...targets: QuotaTarget[]) {
  const key = client.getQueryCache().getAll().find((q) => q.queryKey[3] === 'quota.targets')!.queryKey
  act(() => { client.setQueryData(key, { targets }) })
}

it.each([
  [], [ready, ready], [{ ...ready, node: peer.id }], [{ ...ready, app: 'agy' }],
  [{ ...ready, pool_ref: 'native:' + 'b'.repeat(64) }], [{ ...ready, revision: 'b'.repeat(64) }],
  [{ ...ready, kind: 'balance' }], [{ ...ready, status: 'unverified', available: false }],
] as QuotaTarget[][])('retires an open historical review on a directory change %#', async (...next) => {
  const { user, calls, client } = setup({ targets: [ready], history: recent() })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  refreshDirectory(client, ...next)
  expect((button('开始核实') as HTMLButtonElement).disabled).toBe(true)
  fireEvent.click(button('开始核实'))
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
})

it.each([
  { account_revision: 8 }, { account_ref: provider }, { provider_ref: undefined }, { custody: 'hub' },
])('cannot retarget an open local provider check after refresh %#', async (change) => {
  const target = { ...routed, account_revision: 7 }
  const { user, calls, client } = setup({ targets: [target] })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  refreshDirectory(client, { ...target, ...change })
  expect((button('开始核实') as HTMLButtonElement).disabled).toBe(true)
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
})

it('discards a response received after the observed workspace changed', async () => {
  let release!: () => void
  const waitForVerify = new Promise<void>((resolve) => { release = resolve })
  const { user, calls, client } = setup({ targets: [ready], history: recent(), waitForVerify })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  await user.click(button('开始核实'))
  expect(calls.filter((c) => c.capability === 'account.verify')).toHaveLength(1)
  refreshDirectory(client, { ...ready, pool_ref: 'native:' + 'e'.repeat(64) })
  release()
  await screen.findByText(/未采纳本次结果/)
  expect(screen.queryByText(/本机核实时间/)).toBeNull()
})

it('keeps the completed receipt when a recovered target disappears from the failure list', async () => {
  const { user, client } = setup({ targets: [current] })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  await user.click(button('开始核实'))
  await screen.findByText(/本机核实时间/)
  refreshDirectory(client, ready)
  expect(screen.getByText('默认客户端已登录。')).toBeTruthy()
  expect(screen.getByText(/下方保留本次核实结果/)).toBeTruthy()
  expect((button('再次核实登录') as HTMLButtonElement).disabled).toBe(true)
})

it('blocks new checks while a directory refresh could replace the active workspace', async () => {
  const { user, calls, client } = setup({ targets: [ready], history: recent() })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  let release!: () => void
  const gate = new Promise<void>((resolve) => { release = resolve })
  const original = globalThis.fetch
  vi.stubGlobal('fetch', async (...args: Parameters<typeof fetch>) => {
    await gate
    return original(...args)
  })
  let request!: Promise<void>
  act(() => { request = client.invalidateQueries({ predicate: (q) => q.queryKey[3] === 'quota.targets' }) })
  expect((button('开始核实') as HTMLButtonElement).disabled).toBe(true)
  await act(async () => { release(); await request })
  expect((button('开始核实') as HTMLButtonElement).disabled).toBe(false)
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
})

it.each(['timer', 'suspended'])('rejects an observation that ages out while open (%s)', async (mode) => {
  const now = Date.now()
  const history = [{ ...observed, at: Math.floor(now / 1000) - 3595 }]
  const { calls } = setup({ targets: [ready], history })
  const launch = await screen.findByRole('button', { name: '复核本机登录' })
  vi.useFakeTimers()
  try {
    fireEvent.click(launch)
    if (mode === 'timer') {
      act(() => vi.advanceTimersByTime(10_000))
      expect((button('开始核实') as HTMLButtonElement).disabled).toBe(true)
      expect(screen.getByText(/额度观测已满一小时/)).toBeTruthy()
    } else {
      vi.setSystemTime(now + 10_000)
      fireEvent.click(button('开始核实'))
    }
    expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
    expect(screen.queryByText(/本机核实时间/)).toBeNull()
  } finally {
    vi.useRealTimers()
  }
})

it('offers a separate local check for a recent upstream failure without amending that observation', async () => {
  const history = [{ ...observed, at: Math.floor(Date.now() / 1000) - 10 }]
  const { user, calls } = setup({ targets: [ready], history })
  await user.click(await screen.findByRole('button', { name: '复核本机登录' }))
  expect(screen.getByText(/额度观测记录了授权过期/)).toBeTruthy()
  await user.click(button('开始核实'))
  await screen.findByText(/本机核实时间/)
  expect(screen.getByText(/不能证明上游授权已恢复/)).toBeTruthy()
  await user.click(button('关闭窗口'))
  expect(screen.getByText('授权过期', { selector: '.badge' })).toBeTruthy()
  expect(screen.queryByRole('button', { name: /登录指引/ })).toBeNull()
  expect(calls.filter((c) => c.capability === 'account.verify').map((c) => c.input)).toEqual([{}])
  expect(calls.filter((c) => c.capability === 'telemetry.quota_status')).toHaveLength(1)
})

it.each([
  { seconds: -3605 }, { seconds: 60 }, { result: 'ok' }, { result: 'timeout' },
  { change: { pool_ref: 'other' } }, { change: { pool_ref: undefined } },
  { change: { account_ref: account } }, { change: { revision: 'b'.repeat(64) } },
])('cannot infer a repair target from stale or inconsistent evidence %#', async ({ seconds, result, change }) => {
  setup({ targets: [ready], history: [{
    ...observed, at: Math.floor(Date.now() / 1000) + (seconds ?? -5), status: result ?? observed.status,
    target_v2: { ...observed.target_v2, ...change },
  }] })
  await screen.findByText('就绪')
  await screen.findByText('暂无成功样本')
  expect(screen.queryByRole('button', { name: /复核本机登录|登录指引/ })).toBeNull()
})
