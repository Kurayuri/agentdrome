// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Action, Fields, Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { Usage } from '../src/Usage'

const home: Host = { id: 'h', name: 'Hub', role: 'hub', online: true, last_seen: 1 }
const peer: Host = { ...home, id: 'n', name: 'Node', role: 'node' }

function action(id: string, app = ''): Action {
  return {
    app,
    instance: 'default',
    plugin: 'test',
    capability: {
      id,
      title: id,
      version: 1,
      description: '',
      visibility: 'public',
      effect: ['telemetry.sync', 'quota.collect'].includes(id) ? 'refresh' : 'read',
      resource: '',
      input_schema: { properties: { channel: { enum: ['sessions', 'gateway'] } } },
      output_schema: {},
      presentation: '',
    },
  }
}

function mount(results: Record<string, unknown>, node = home) {
  const defaults: Record<string, unknown> = {
    'telemetry.summary': { groups: [], requests: 0 },
    'telemetry.history': { records: [] },
    'telemetry.quota': { observations: [] },
    'telemetry.health': { pending: 0, scheduled: false, quota: false },
  }
  const events: { node: string; capability: string; input: Fields }[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    events.push(body)
    return Response.json({ status: 'ok', result: results[body.capability] ?? defaults[body.capability] })
  })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const switchTo = vi.fn()
  const launch = vi.fn()
  const dashboard = {
    api: apiClient('synthetic', vi.fn()),
    local: node,
    nodes: node.role === 'hub' ? [home, peer] : [node],
    snapshot: { node, nodes: [], bindings: [], plugins: [] },
    actions: [
      action('telemetry.summary'),
      action('telemetry.history'),
      action('telemetry.quota'),
      action('telemetry.health', 'codex'),
      action('telemetry.sync', 'codex'),
      action('quota.collect', 'codex'),
    ],
    conflicts: [],
    alternatives: [],
    launch,
    switchTo,
  }
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={dashboard}>
        <Usage />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { events, launch, switchTo, user: userEvent.setup() }
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('uses the host deadlines for reads and confirmations', async () => {
  const timeout = vi.spyOn(AbortSignal, 'timeout')
  vi.stubGlobal('fetch', async () => Response.json({ status: 'ok' }))
  const api = apiClient('synthetic', vi.fn())
  await api.snapshot()
  await api.confirm(home.id, 'once')
  expect(timeout.mock.calls).toEqual([[115_000], [345_000]])
})

it('shows batches paused after a hub change separately from the total', async () => {
  mount(
    { 'telemetry.health': { pending: 3, paused: 2, last_error: 'hub_binding_changed' } },
    peer,
  )
  await screen.findByText('其中 2 批暂停')
  expect(screen.getByText('中心配对已变化')).toBeTruthy()
})

it.each([
  {},
  { last_success: null, last_error: null, has_more: null, remaining: null, deferred: null },
])('distinguishes a successful quota check from the first session collection (%j)', async (usage) => {
  const { user, events, launch } = mount(
    { 'telemetry.health': { pending: 0, last_success: 1717000000, usage } },
    { ...home, role: 'standalone' },
  )
  await screen.findByText('尚未采集用量')
  expect(screen.queryByText(/最近采集（含配额）/)).toBeNull()
  await user.selectOptions(screen.getByLabelText('筛选应用'), 'codex')
  await user.click(await screen.findByRole('button', { name: '查看全部时间' }))
  await screen.findByText('所选时段暂无用量记录')
  for (const id of ['telemetry.summary', 'telemetry.history', 'telemetry.quota']) {
    const input = events.filter((event) => event.capability === id).at(-1)?.input
    expect(input?.app).toBe('codex')
    expect(input?.from).toBeUndefined()
    expect(input?.to).toBeUndefined()
  }
  expect(screen.queryByRole('button', { name: '查看全部时间' })).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it('keeps quota and upload failures separate from usage progress', async () => {
  mount(
    {
      'telemetry.health': {
        pending: 3,
        last_error: 'quota_unavailable',
        usage: {
          last_success: 1717000000,
          last_error: 'usage_ingest_failed',
          remaining: 1234,
          has_more: true,
          deferred: 5,
        },
      },
    },
    peer,
  )
  await screen.findByText('1,234 条用量待入账，5 个来源延后采集')
  expect(screen.getByText('用量写入失败，未能获取配额')).toBeTruthy()
  expect(screen.getByRole('cell', { name: '3' })).toBeTruthy()
  expect(screen.queryByText('尚未采集用量')).toBeNull()
})

it('labels legacy health without claiming a successful usage run', async () => {
  mount({ 'telemetry.health': { pending: 0, last_success: 1717000000 } })
  await screen.findByText('用量状态未知')
  expect(screen.getByText(/最近采集（含配额）/)).toBeTruthy()
  expect(screen.queryByText('尚未采集用量')).toBeNull()
})

it('filters pending gateway measurements by source even if the ledger is empty', async () => {
  const { user } = mount({
    'telemetry.health': {
      pending: 0,
      gateway_pending: 7,
      gateway_pending_by_node: { n: 5, unpaired: 2 },
    },
  })
  await user.click(screen.getByRole('button', { name: '网关实测' }))
  await screen.findByText(/7 条网关记录待入账/)
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), 'unpaired')
  await screen.findByText(/2 条网关记录待入账/)
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), home.id)
  expect(screen.queryByText(/网关记录待入账/)).toBeNull()
})

it('keeps the source selector usable after a filter removes all imported nodes', async () => {
  const results = { 'telemetry.summary': { groups: [{ node: 'archive', app: 'agy' }], requests: 0 } }
  const { user, events } = mount(results, { ...home, role: 'standalone' })
  const source = await screen.findByLabelText('筛选来源节点')
  results['telemetry.summary'].groups = []
  await user.selectOptions(source, home.id)
  await screen.findByText('所选时段暂无用量记录')
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), '')
  const queries = events.filter((event) => event.capability === 'telemetry.summary')
  expect(queries.map((event) => event.input.node)).toEqual([undefined, home.id, undefined])
})

it('does not refresh the hub while reading another node’s records', async () => {
  const { events, launch, switchTo, user } = mount({})
  const today = new Date()
  today.setHours(0, 0, 0, 0)
  const tomorrow = new Date(today)
  tomorrow.setDate(today.getDate() + 1)
  await user.click(screen.getByRole('button', { name: '今天' }))
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), peer.id)
  await screen.findByText('所选时段暂无用量记录')
  for (const name of ['telemetry.summary', 'telemetry.history', 'telemetry.quota']) {
    expect(events.filter((e) => e.capability === name).at(-1)).toMatchObject({
      node: home.id,
      input: { node: peer.id, from: +today / 1000, to: +tomorrow / 1000 },
    })
  }
  expect(screen.queryByRole('button', { name: '同步 Codex' })).toBeNull()
  expect(screen.queryByRole('button', { name: /查询 Codex/ })).toBeNull()
  await user.click(screen.getByRole('button', { name: '切换至 Node' }))
  expect(switchTo).toHaveBeenCalledWith(peer)
  expect(launch).not.toHaveBeenCalled()
})

it('keeps legacy selectors and daily pricing fields even without live pairings or adapters', async () => {
  const row = {
    node: 'archive',
    app: 'gemini',
    at: 0,
    end: 86400,
    id: 'daily:fixture',
    provider: 'p',
    source: 'daily',
    requests: 10,
    success_count: 9,
    avg_latency_ms: '15.25',
    model: 'served',
    request_model: 'asked',
    pricing_model: 'charged',
    input: 100,
    output: 50,
    cache_read: 3,
    cache_write: 2,
    tier: 'priority',
    tier_source: 'response',
    cost_kind: 'recorded',
    // Rounding a JS Number first would incorrectly display $0.140001.
    cost_usd: '0.140000499999999999',
  }
  const { events, user } = mount(
    {
      'telemetry.summary': { ...row, groups: [row], recorded_usd: row.cost_usd, estimated_usd: '0' },
      'telemetry.history': { records: [row] },
      'telemetry.quota': {
        observations: [
          {
            ...row,
            status: 'ok',
            metrics: [{ label: 'Daily', remaining: 60, total: 100, unit: 'requests' }],
          },
        ],
      },
    },
    { ...home, role: 'standalone' },
  )
  await user.click(screen.getByRole('button', { name: '全部' }))
  await user.selectOptions(await screen.findByLabelText('筛选来源节点'), 'archive')
  await user.selectOptions(await screen.findByLabelText('筛选应用'), 'gemini')
  await screen.findByText('平均 15.25 ms')
  expect(events.filter((e) => e.capability === 'telemetry.summary').at(-1)?.input).toEqual({
    node: 'archive',
    app: 'gemini',
  })
  expect(screen.getByText('成功 9')).toBeTruthy()
  expect(screen.getByText('总量 100 次')).toBeTruthy()
  expect(screen.getByText('缓存读 / 写 3 / 2')).toBeTruthy()
  expect(screen.getByText('$0.14', { selector: 'strong' })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '计量明细' }))
  for (const value of ['asked', 'charged', '服务响应', row.cost_usd]) {
    expect(screen.getByText(value)).toBeTruthy()
  }
})
