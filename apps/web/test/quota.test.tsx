// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Action, Fields, Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { Usage } from '../src/Usage'
import { quotaInput, type QuotaTarget, type Sample } from '../src/quota'

const home: Host = { id: 'h', name: 'Studio', role: 'hub', online: true, last_seen: 1 }
const peer: Host = { ...home, id: 'n', name: 'Edge', role: 'node' }

function action(id: string, app = '', refresh = false): Action {
  return {
    app,
    instance: 'default',
    plugin: 'demo',
    capability: {
      id,
      version: 1,
      effect: refresh ? 'refresh' : 'read',
      title: id,
      description: '',
      resource: 'quota',
      visibility: 'public',
      presentation: '',
      output_schema: {},
      input_schema: { properties: { account_ref: {}, target_id: {}, provider: {}, status: {} } },
    },
  }
}
function provider(i: number): QuotaTarget {
  return {
    node: home.id,
    app: 'codex',
    id: 'provider:p' + i,
    revision: 'v' + i,
    account_ref: 'a' + i,
    provider_ref: 'p' + i,
    provider_name: 'Provider ' + i,
    account_name: 'Member ' + i,
    kind: 'balance',
    capability: 'quota.balance',
    available: true,
    status: 'ready',
    login_status: 'unknown',
    custody: 'hub',
  }
}

function setup(targets: QuotaTarget[], samples: Sample[] = []) {
  const calls: { capability: string; node: string; app: string; input: Fields }[] = []
  const actions = [
    action('telemetry.summary'),
    action('telemetry.history'),
    action('telemetry.quota'),
    action('telemetry.quota_status'),
    ...['agy', 'codex'].flatMap((app) => [
      action('quota.targets', app),
      action('quota.query', app, true),
      action('telemetry.quota_refresh', app, true),
    ]),
  ]
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    const results: Record<string, unknown> = {
      'telemetry.summary': { groups: [], requests: 0 },
      'telemetry.history': { records: [] },
      'telemetry.quota': { observations: [] },
      'quota.targets': { targets: targets.filter((entry) => entry.app === body.app) },
      'telemetry.quota_status': {
        items: samples,
        has_more: false,
        pools: 1,
        total: samples.length,
        measured_pools: 1,
        balances: [{ key: 'daily', pools: 1, unit: 'USD', remaining: 0 }],
      },
    }
    if (!Object.hasOwn(results, body.capability)) throw new Error('Unexpected refresh')
    return Response.json({ status: 'ok', result: results[body.capability] })
  })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const launch = vi.fn()
  const workspace = {
    api: apiClient('test', vi.fn()),
    local: home,
    nodes: [home, peer],
    snapshot: { node: home, nodes: [home, peer], bindings: [], plugins: [] },
    actions,
    conflicts: [],
    alternatives: [],
    launch,
    switchTo: vi.fn(),
  }
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={workspace}>
        <Usage />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { calls, client, launch, user: userEvent.setup() }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('never refreshes on mount or invalidation and previews only selected references of the same app', async () => {
  const targets = [
    provider(1),
    provider(2),
    { ...provider(3), status: 'hub_only', available: false },
    {
      ...provider(4),
      app: 'agy',
      id: 'native:current',
      kind: 'native' as const,
      login_status: 'authenticated',
    },
  ]
  const { calls, client, launch, user } = setup(targets)
  const codex = within(await screen.findByRole('region', { name: 'Codex 配额目标' }))
  expect(await screen.findByText('当前登录，无法核实额度池')).toBeTruthy()
  expect((codex.getByRole('checkbox', { name: '选择 Provider 3' }) as HTMLInputElement).disabled).toBe(true)
  await user.click(codex.getByRole('checkbox', { name: '选择 Provider 1' }))
  await user.click(codex.getByRole('checkbox', { name: '选择 Provider 2' }))
  await client.invalidateQueries()
  expect(
    calls.every((r) => !['quota.query', 'telemetry.quota_refresh', 'quota.collect'].includes(r.capability)),
  ).toBe(true)
  expect(launch).not.toHaveBeenCalled()
  await user.click(codex.getByRole('button', { name: '刷新并入账（2/16）' }))
  expect(launch).toHaveBeenCalledWith(
    expect.objectContaining({
      fixed: true,
      action: expect.objectContaining({
        app: 'codex',
        capability: expect.objectContaining({ id: 'telemetry.quota_refresh' }),
      }),
      input: {
        targets: [
          { id: 'provider:p1', revision: 'v1' },
          { id: 'provider:p2', revision: 'v2' },
        ],
      },
    }),
  )
  const agy = within(screen.getByRole('region', { name: 'Antigravity 配额目标' }))
  expect(agy.getByText(/已登录/)).toBeTruthy()
  await user.click(agy.getByRole('button', { name: '仅查询' }))
  expect(launch).toHaveBeenLastCalledWith(
    expect.objectContaining({
      fixed: true,
      action: expect.objectContaining({
        app: 'agy',
        capability: expect.objectContaining({ id: 'quota.query' }),
      }),
      input: { id: 'native:current', revision: 'v4' },
    }),
  )
})

it('discards a selection on rebinding, caps it at 16 and hides mismatched node actions', async () => {
  const targets = Array.from({ length: 17 }, (_, i) => provider(i))
  const { client, user } = setup(targets)
  await screen.findByRole('region', { name: 'Codex 配额目标' })
  const boxes = screen.getAllByRole('checkbox') as HTMLInputElement[]
  for (const box of boxes.slice(0, 16)) await user.click(box)
  expect(boxes[16].disabled).toBe(true)
  targets[0].revision = 'changed'
  await client.invalidateQueries()
  await screen.findByRole('button', { name: '刷新并入账（0/16）' })
  targets[0].node = peer.id
  await client.invalidateQueries()
  await screen.findByText(/目标或节点身份不符/)
  expect(screen.queryAllByRole('button', { name: '仅查询' })).toHaveLength(0)
})

it('shows latest failure and past zero balance, applies scoped filters to both quota views only', async () => {
  const now = Math.floor(Date.now() / 1000)
  const sample: Sample = {
    node: peer.id,
    app: 'codex',
    provider: 'p1',
    status: 'rate_limited',
    at: now,
    last_success_at: now - 900,
    target_v2: { id: 'provider:p1', revision: 'old', account_ref: 'a1', provider_ref: 'p1', plan: 'Pro' },
    metrics: [{ label: 'Daily', unit: 'USD', remaining: 0, reset_at: now - 1 }],
  }
  const { calls, user } = setup([provider(1)], [sample])
  await screen.findByText('剩余 0 USD')
  expect(screen.getByText(/历史值 · 15 分钟前/)).toBeTruthy()
  expect(screen.getByText(/已到重置时间/)).toBeTruthy()
  expect(screen.getByText(/套餐 · Pro/)).toBeTruthy()
  expect((screen.getByLabelText('配额账号') as HTMLInputElement).disabled).toBe(true)
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), peer.id)
  await user.selectOptions(screen.getByLabelText('筛选应用'), 'codex')
  expect(screen.queryByRole('region', { name: 'Codex 配额目标' })).toBeNull()
  await user.type(screen.getByLabelText('配额账号'), 'a1')
  await user.type(screen.getByLabelText('配额供应商'), 'p1')
  await user.type(screen.getByLabelText('目标 ID'), 'provider:p1')
  await user.selectOptions(screen.getByLabelText('观测结果'), 'rate_limited')
  await user.click(screen.getByRole('button', { name: '筛选配额' }))
  await waitFor(() => {
    for (const id of ['telemetry.quota', 'telemetry.quota_status']) {
      const call = calls.filter((event) => event.capability === id).at(-1)
      expect(call?.node).toBe(home.id)
      expect(call?.input).toMatchObject({
        node: peer.id,
        app: 'codex',
        account_ref: 'a1',
        provider: 'p1',
        target_id: 'provider:p1',
        status: 'rate_limited',
      })
    }
  })
  expect(calls.filter((r) => r.capability === 'telemetry.summary').every((r) => !r.input.target_id)).toBe(
    true,
  )
})

it('keeps unsupported target fields out of legacy history reads', () => {
  const legacy = action('telemetry.quota')
  legacy.capability.input_schema = { properties: { provider: {} } }
  expect(
    quotaInput([legacy], 'telemetry.quota', { target_id: 'x', provider: 'p', account_ref: 'u' }, 'n'),
  ).toEqual({ provider: 'p' })
})

it('marks an earlier default login as historical after the directory binding changes', async () => {
  const current: QuotaTarget = {
    node: home.id,
    app: 'codex',
    id: 'native:current',
    revision: 'original',
    pool_ref: 'pool-A',
    kind: 'native',
    capability: 'quota.native',
    available: true,
    status: 'ready',
    login_status: 'authenticated',
    custody: 'local',
  }
  const at = Math.floor(Date.now() / 1000)
  const sample: Sample = {
    node: home.id,
    app: 'codex',
    provider: 'native',
    status: 'ok',
    at,
    last_success_at: at,
    target_v2: { id: current.id, revision: current.revision, pool_ref: current.pool_ref },
    metrics: [{ label: 'Weekly', percent: 93 }],
  }
  const { client } = setup([current], [sample])
  await screen.findByRole('region', { name: 'Codex 配额目标' })
  const row = within((await screen.findByText('已用 93%')).closest('tr')!)
  expect(row.getByText('当前原生登录')).toBeTruthy()
  current.revision = 'changed'
  current.pool_ref = 'pool-B'
  await client.invalidateQueries()
  expect(await row.findByText(/采样时的登录，无法核实为同一账号/)).toBeTruthy()
  expect(row.queryByText('当前原生登录')).toBeNull()
  expect(row.getByText(/历史值 · 刚刚/)).toBeTruthy()
})
