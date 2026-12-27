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
const outputs: Record<string, string[]> = {
  'telemetry.summary': ['requests', 'input', 'output', 'cost_usd', 'groups'],
  'telemetry.history': ['records', 'has_more'],
  'telemetry.reprice': ['receipt', 'eligible', 'repriced', 'estimated_usd', 'skipped', 'unknown', 'changes', 'has_more'],
  'telemetry.reconcile': ['counts', 'pairs', 'has_more'],
  'telemetry.exclusions': ['items', 'has_more'],
  'pricing.quote': ['records'],
}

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
      visibility: ['telemetry.reprice', 'telemetry.exclusions'].includes(id) ? 'local' : 'public',
      effect: ['telemetry.sync', 'quota.collect'].includes(id) ? 'refresh' : 'read',
      resource: '',
      input_schema: { properties: {
        node: { type: 'string' }, app: { type: 'string' }, from: { type: 'integer' }, to: { type: 'integer' },
        limit: { type: 'integer' }, offset: { type: 'integer' }, instance: { type: 'string' },
        channel: { type: 'string', enum: ['sessions', 'gateway'] }, records: { type: 'array' },
      } },
      output_schema: { type: 'object', required: outputs[id] },
      presentation: '',
    },
  }
}

function mount(results: Record<string, unknown>, node = home, enhanced = false, repriceSource?: boolean,
  configure?: (actions: Action[]) => void, local = node) {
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
    local,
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
  if (enhanced) {
    for (const row of dashboard.actions.slice(0, 2)) {
      Object.assign(row.capability.input_schema.properties!, {
        account_map: { type: 'array' }, account_alias: { type: 'string' }, tier: { type: 'string' },
      })
    }
    dashboard.actions.push(action('telemetry.reconcile'), action('telemetry.exclusions'))
  }
  if (repriceSource !== undefined) {
    const reprice = action('telemetry.reprice')
    reprice.capability.effect = 'write'
    const readers = dashboard.actions.slice(0, 2)
    if (repriceSource) readers.push(reprice)
    for (const row of readers) {
      Object.assign(row.capability.input_schema.properties!, { source: { type: 'string' } })
    }
    dashboard.actions.push(reprice, action('pricing.quote'))
  }
  if ('provider.list' in results) dashboard.actions.push(action('provider.list'))
  configure?.(dashboard.actions)
  const view = () => (
    <QueryClientProvider client={client}>
      <Workspace.Provider value={{ ...dashboard }}>
        <Usage />
      </Workspace.Provider>
    </QueryClientProvider>
  )
  const { rerender } = render(view())
  const refresh = (change: (actions: Action[]) => void) => {
    change(dashboard.actions)
    rerender(view())
  }
  return { events, launch, switchTo, refresh, user: userEvent.setup() }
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
  mount({ 'telemetry.health': { pending: 3, paused: 2, last_error: 'hub_binding_changed' } }, peer)
  await screen.findByText('其中 2 批暂停')
  expect(screen.getByText('中心配对已变化')).toBeTruthy()
})

it.each([{}, { last_success: null, last_error: null, has_more: null, remaining: null, deferred: null }])(
  'distinguishes a successful quota check from the first session collection (%j)',
  async (usage) => {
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
  },
)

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

const measured = {
  id: 'probe', app: 'codex', model: 'local-test', at: 1717000000, provider: 'p',
  cost_kind: 'unknown', requests: 1, input: 9, output: 3, cache_read: 0, cache_write: 0,
}
const reconciled = {
  counts: { linked: 0, ambiguous: 0, sessions_only: 1, gateway_only: 1, no_session_id: 0, no_gateway_id: 0 },
  pairs: [], has_more: false,
}

it('requires an explicit return to sessions when gateway support disappears', async () => {
  const { user, events, refresh } = mount({}, peer)
  await user.click(screen.getByRole('button', { name: '网关实测' }))
  await screen.findByText('所选范围暂无网关回包用量')
  events.length = 0
  refresh((actions) => { delete actions[1].capability.input_schema.properties!.channel })
  await screen.findByText(/已不支持单独查询网关用量/)
  expect(events.some((e) => e.capability === 'telemetry.history')).toBe(false)
  await user.click(screen.getByRole('button', { name: '返回本地会话与导入' }))
  await screen.findByText('所选时段暂无用量记录')
  expect(events.find((e) => e.capability === 'telemetry.history')!.input).not.toHaveProperty('channel')
})

it('pins the selected repricing plugin only on a supporting local host', async () => {
  const bodies: Fields[] = []
  vi.stubGlobal('fetch', async (_: string, init: RequestInit) => {
    bodies.push(JSON.parse(String(init.body)))
    return Response.json({ status: 'preview', operation_id: 'local' })
  })
  const api = apiClient('synthetic', vi.fn())
  const price = action('telemetry.reprice')
  price.capability.effect = 'write'
  await api.invoke(home.id, price, { channel: 'gateway' }, { localNode: home.id })
  await api.invoke(home.id, price, { channel: 'sessions' })
  expect(bodies[0].expected_plugin).toBe(price.plugin)
  expect(bodies[1]).not.toHaveProperty('expected_plugin')
})

it.each([peer, { ...home, role: 'standalone' as const }])(
  'reads and previews the exact local gateway page on $role without invoking the upstream', async (node) => {
    const { user, events, launch } = mount({
      'telemetry.history': { records: [{ ...measured, node: node.id, source: 'gateway' }], has_more: true },
      'telemetry.reconcile': reconciled,
    }, node, true, true)
    await user.click(screen.getByRole('button', { name: '网关实测' }))
    await screen.findByText(/同一请求可能同时出现在会话与网关中/)
    expect(screen.queryByText('配额观测')).toBeNull()
    await user.selectOptions(screen.getByLabelText('筛选应用'), 'codex')
    await user.click(await screen.findByRole('button', { name: '下一页' }))
    await user.click(await screen.findByRole('button', { name: '补齐本页费用' }))
    const history = events.filter((e) => e.capability === 'telemetry.history').at(-1)!
    expect(history).toMatchObject({ node: node.id, input: { app: 'codex', channel: 'gateway', offset: 15 } })
    expect(launch).toHaveBeenCalledWith(expect.objectContaining({
      fixed: true, input: history.input, action: expect.objectContaining({ capability: expect.objectContaining({ id: 'telemetry.reprice' }) }),
    }))
    await user.click(screen.getByRole('button', { name: '核账与排除原因' }))
    await screen.findByText(/仅会话 1 组，仅网关 1 组/)
    const comparison = events.find((e) => e.capability === 'telemetry.reconcile')!
    expect(comparison).toMatchObject({ node: node.id, input: { app: 'codex', offset: 0 } })
    expect(comparison.input).not.toHaveProperty('channel')
    expect(events.some((e) => !/^telemetry\.(summary|history|quota|health|reconcile)$/.test(e.capability))).toBe(false)
  },
)

it.each(['old', 'sessions-only', 'incomplete-output', 'refresh', 'other-ledger'])(
  'keeps v1 reads unqualified for %s and checks the independent reconciliation contract', async (reason) => {
    const { user, events } = mount({ 'telemetry.reconcile': reconciled }, peer, true, undefined, (actions) => {
      const history = actions[1]
      const cap = history.capability
      if (reason === 'old') delete cap.input_schema.properties!.channel
      if (reason === 'sessions-only') cap.input_schema.properties!.channel.enum = ['sessions']
      if (reason === 'incomplete-output') cap.output_schema.required = ['records']
      if (reason === 'refresh') cap.effect = 'refresh'
      if (reason === 'other-ledger') history.plugin = 'other'
    })
    await screen.findByText('所选时段暂无用量记录')
    expect(screen.queryByRole('button', { name: '网关实测' })).toBeNull()
    await user.click(screen.getByRole('button', { name: '核账与排除原因' }))
    await screen.findByText(/仅会话 1 组，仅网关 1 组/)
    expect(events.some((e) => Object.hasOwn(e.input, 'channel'))).toBe(false)
  },
)

it.each(['remote', 'no-rates', 'wrong-output', 'wrong-visibility', 'no-channel', 'no-offset'])(
  'keeps the gateway page readable without offering mismatched writes (%s)', async (reason) => {
    const { user, launch } = mount({
      'telemetry.history': { records: [{ ...measured, node: peer.id, source: 'gateway' }] },
    }, peer, true, true, (actions) => {
      const cap = actions.find((a) => a.capability.id === 'telemetry.reprice')!.capability
      if (reason === 'no-rates') actions.pop()
      if (reason === 'wrong-output') cap.output_schema.required = ['receipt']
      if (reason === 'wrong-visibility') cap.visibility = 'public'
      if (reason === 'no-channel') delete cap.input_schema.properties!.channel
      if (reason === 'no-offset') delete cap.input_schema.properties!.offset
      const compare = actions.find((a) => a.capability.id === 'telemetry.reconcile')!.capability
      compare.output_schema.required = ['counts']
    }, reason === 'remote' ? home : peer)
    await user.click(screen.getByRole('button', { name: '网关实测' }))
    await screen.findByText('9 / 3')
    expect(screen.queryByRole('button', { name: '补齐本页费用' })).toBeNull()
    if (reason === 'remote') {
      expect(screen.getByText(/补价需在该设备的本地控制台操作/)).toBeTruthy()
      expect(screen.queryByRole('button', { name: '核账与排除原因' })).toBeNull()
    }
    expect(launch).not.toHaveBeenCalled()
  },
)

it.each([['managed_cli', '受管 CLI（具名实例未知）'], ['named-01', 'named-01']])(
  'retains the observed instance filter and labels %s accurately', async (instance, label) => {
    const { user, events } = mount({ 'telemetry.history': {
      records: [{ ...measured, node: peer.id, source: 'codex_session', metadata_v2: { instance } }],
    } }, peer, true)
    await user.click(screen.getByRole('button', { name: '筛选与账号映射' }))
    expect(screen.getByText(/managed_cli 表示受管 CLI/)).toBeTruthy()
    await user.type(screen.getByLabelText('实例'), instance)
    await user.click(screen.getByRole('button', { name: '应用筛选' }))
    await user.click(await screen.findByRole('button', { name: '计量明细' }))
    expect(screen.getByText(label)).toBeTruthy()
    expect(events.filter((e) => e.capability === 'telemetry.history').at(-1)?.input.instance).toBe(instance)
  },
)

it.each(['binding', 'history', 'schema'])(
  'pauses an active filter instead of widening the query after a %s change',
  async (change) => {
    const { user, refresh, events } = mount({
      'telemetry.history': { records: [{ ...measured, cost_kind: 'unknown', cost_usd: undefined }] },
    }, home, true, true)
    await user.click(screen.getByRole('button', { name: '筛选与账号映射' }))
    await user.type(screen.getByLabelText('实例'), 'managed_cli')
    await user.click(screen.getByRole('button', { name: '应用筛选' }))
    await screen.findByRole('button', { name: '补齐本页费用' })
    const applied = events.length
    refresh((actions) => {
      const [summary, history] = actions
      if (change === 'binding') summary.plugin = history.plugin = 'replacement'
      if (change === 'history') history.plugin = 'replacement'
      if (change === 'schema') delete history.capability.input_schema.properties!.instance
    })
    const clear = await screen.findByRole('button', { name: '清除用量筛选' })
    expect(screen.queryByRole('button', { name: '补齐本页费用' })).toBeNull()
    expect(events.slice(applied).some((e) => ['telemetry.summary', 'telemetry.history'].includes(e.capability))).toBe(false)
    await user.click(clear)
    await screen.findByRole('button', { name: '计量明细' })
    const latest = events.filter((e) => e.capability === 'telemetry.history').at(-1)!
    expect(latest.input).not.toHaveProperty('instance')
    expect(latest.input.offset).toBe(0)
  },
)

it('filters pending gateway measurements by source even if the ledger is empty', async () => {
  const { user } = mount({
    'telemetry.health': {
      pending: 0,
      gateway_pending: 7,
      gateway_pending_by_node: { n: 5, unpaired: 2 },
      gateway_incompatible_nodes: ['n'],
    },
  })
  await user.click(screen.getByRole('button', { name: '网关实测' }))
  await screen.findByText(/7 条网关记录待入账/)
  expect(screen.getByText(/请升级中心账本插件/)).toBeTruthy()
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), 'unpaired')
  await screen.findByText(/2 条网关记录待入账/)
  expect(screen.queryByText(/请升级中心账本插件/)).toBeNull()
  await user.selectOptions(screen.getByLabelText('筛选来源节点'), home.id)
  expect(screen.queryByText(/网关记录待入账/)).toBeNull()
})

it('only labels gateway rows with the catalog name for their original provider binding', async () => {
  const row = {
    node: peer.id,
    app: 'codex',
    at: 1717000000,
    requests: 1,
    model: 'served',
    provider: 'route-id',
    source: 'gateway',
    cost_kind: 'unknown',
    input: 10,
    output: 4,
    cache_read: 0,
    cache_write: 0,
  }
  const meta = { provider_ref: 'route-id', provider_revision: '2', account_ref: 'a' }
  const { user } = mount({
    'provider.list': {
      providers: [{ id: 'route-id', name: '当前线路', revision: 2, account_id: 'a', app: 'codex' }],
    },
    'telemetry.history': {
      records: [
        { ...row, id: 'current', metadata_v2: meta },
        { ...row, id: 'renamed', metadata_v2: { ...meta, provider_revision: '1' } },
        { ...row, id: 'changed', metadata_v2: { ...meta, account_ref: 'b' } },
        { ...row, id: 'other-app', app: 'agy', metadata_v2: meta },
        { ...row, id: 'legacy' },
      ],
    },
  })
  await user.click(screen.getByRole('button', { name: '网关实测' }))
  await screen.findByText('当前线路')
  expect(screen.getByText('route-id · 修订 1')).toBeTruthy()
  expect(screen.getAllByText('route-id · 修订 2')).toHaveLength(2)
  expect(screen.getByText('route-id')).toBeTruthy()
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

it.each([true, false])('keeps exact metering filters on ledger queries and repricing (compatible %s)', async (compatible) => {
  const row = {
    node: home.id, app: 'grokbuild', source: 'grok_session', model: 'grok-test',
    requests: 1, input: 14, output: 24, cache_read: 7, cache_write: 0,
    cost_kind: 'unknown', cost_usd: '0', unknown_requests: 1,
  }
  const { events, user, launch } = mount({
    'telemetry.summary': { ...row, groups: [row], prompt_model_groups: 1, recorded_usd: '0', estimated_usd: '0' },
    'telemetry.history': { records: [{ ...row, id: 'sample', at: 1000 }] },
  }, home, false, compatible)
  await user.selectOptions(await screen.findByLabelText('筛选应用'), row.app)
  await user.selectOptions(screen.getByLabelText('筛选计量来源'), row.source)
  await screen.findByText(/总数中包含 1 条 Grok Build 轮次汇总/)
  const current = (id: string) => events.filter((e) => e.capability === 'telemetry.' + id).at(-1)?.input
  const expected = { app: row.app, source: row.source }
  expect(current('history')).toMatchObject(expected)
  expect(current('summary')).toMatchObject(expected)
  expect(current('quota')).not.toHaveProperty('source')
  if (compatible) {
    await user.click(screen.getByRole('button', { name: '补齐本页费用' }))
    expect(launch).toHaveBeenCalledWith(expect.objectContaining({ input: current('history'), fixed: true }))
  } else {
    expect(screen.queryByRole('button', { name: '补齐本页费用' })).toBeNull()
    expect(screen.getByText(/当前补价插件不支持计量来源筛选/)).toBeTruthy()
  }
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
    false,
    undefined,
    (actions) => { for (const row of actions) delete row.capability.input_schema.properties!.channel },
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

it('shows v2 attribution, both tiers and exact charge components without rounding', async () => {
  const record = {
    id: 'usage-v2',
    node: home.id,
    app: 'codex',
    at: 1717000000,
    requests: 1,
    model: 'served',
    provider: 'native',
    source: 'codex_session',
    cost_kind: 'estimate',
    cost_usd: '0.000012',
    input: 10,
    output: 1,
    cache_read: 0,
    cache_write: 0,
    metadata_v2: {
      evidence: 'selected',
      account_ref: 'local-account',
      request_tier: 'fast',
      response_tier: 'standard',
      tokens_known: true,
    },
    quote_v2: {
      catalog: 'fixture',
      version: 'v27',
      model: 'exact',
      tier_multiplier: '1',
      provider_multiplier: '1',
      rates: { input: '1', output: '2', cache_read: null, cache_write: null },
      components: { input: '0.00001', output: '0.000002', cache_read: '0', cache_write: '0' },
    },
  }
  const { user } = mount({ 'telemetry.history': { records: [record] } })
  await user.click(await screen.findByRole('button', { name: '计量明细' }))
  for (const value of [
    '配置选择，未经客户端核实',
    'local-account',
    'fast',
    'standard',
    'exact',
    'fixture · v27',
    '0.00001',
    '0.000002',
  ]) {
    expect(screen.getByText(value)).toBeTruthy()
  }
})

it('does not present an unmeasured failure as a zero-token or free request', async () => {
  const row = {
    id: 'gateway:missing',
    node: home.id,
    app: 'codex',
    at: 1717000000,
    requests: 1,
    model: 'served',
    provider: 'native',
    source: 'gateway',
    cost_kind: 'unknown',
    input: 0,
    output: 0,
    cache_read: 0,
    cache_write: 0,
    status_code: 429,
    metadata_v2: { tokens_known: false, outcome: 'failed', evidence: 'unknown' },
  }
  mount({
    'telemetry.history': { records: [row] },
    'telemetry.summary': {
      ...row,
      groups: [row],
      unknown_requests: 1,
      unknown_token_requests: 1,
    },
  })
  expect(await screen.findByText('未返回计量')).toBeTruthy()
  expect(screen.queryByText('0 / 0')).toBeNull()
  expect(screen.queryByText('$0.00')).toBeNull()
})

it('sends explicit account aliases to both usage queries, leaving the source evidence unchanged', async () => {
  const row = {
    id: 'mapped',
    node: 'h',
    app: 'codex',
    at: 1717000000,
    model: 'demo',
    provider: 'p',
    requests: 1,
    cost_kind: 'unknown',
    source: 'codex_session',
    input: 2,
    output: 1,
    cache_read: 0,
    cache_write: 0,
    metadata_v2: { account_ref: 'account01', evidence: 'verified' },
  }
  const { user, events } = mount({ 'telemetry.history': { records: [row] } }, home, true)
  await screen.findByRole('button', { name: '计量明细' })
  await user.click(screen.getByRole('button', { name: '筛选与账号映射' }))
  await user.selectOptions(
    screen.getByLabelText('从本页添加'),
    screen.getByRole('option', { name: /account01/ }),
  )
  await user.type(screen.getByLabelText('分组别名'), 'primary')
  await user.selectOptions(screen.getByLabelText('仅统计指定别名'), 'primary')
  await user.type(screen.getByLabelText('服务档位'), 'priority')
  await user.click(screen.getByRole('button', { name: '应用筛选' }))
  await screen.findByRole('button', { name: /已应用/ })
  for (const op of ['telemetry.summary', 'telemetry.history']) {
    const input = events.filter((e) => e.capability === op).at(-1)?.input
    expect(input?.account_map).toEqual([
      { node: 'h', app: 'codex', account_ref: 'account01', alias: 'primary' },
    ])
    expect(input?.tier).toBe('priority')
    expect(input?.account_alias).toBe('primary')
  }
  expect(events.filter((e) => e.capability === 'telemetry.quota').at(-1)?.input.tier).toBeUndefined()
  expect(row.metadata_v2).toEqual({ account_ref: 'account01', evidence: 'verified' })
})

it('only reads reconciliation on demand and distinguishes a missing measure from a token difference', async () => {
  const point = { id: 'S01', at: 1717000000, model: 'demo', tokens: [3, 4, 1, 0] }
  const { user, events } = mount(
    {
      'telemetry.reconcile': {
        counts: {
          linked: 1,
          ambiguous: 0,
          sessions_only: 1,
          gateway_only: 0,
          no_session_id: 7,
          no_gateway_id: 9,
        },
        pairs: [
          {
            app: 'codex',
            node: 'h',
            request_id: 'response:abc',
            status: 'unmeasured',
            sessions: point,
            gateway: { ...point, id: 'G01', tokens: null },
          },
        ],
      },
      'telemetry.exclusions': {
        items: [
          {
            reason: 'covered_by_day',
            excluded: { ...point, node: 'z', app: 'agy', requests: 1 },
            witness: { ...point, id: 'day', node: 'z', app: 'agy', requests: 4 },
          },
        ],
      },
    },
    home,
    true,
  )
  expect(events.some((e) => e.capability === 'telemetry.reconcile')).toBe(false)
  await user.click(screen.getByRole('button', { name: '核账与排除原因' }))
  await screen.findByText('缺少计量')
  expect(screen.getByText('未返回计量')).toBeTruthy()
  expect(screen.getByText('3 / 4 / 1 / 0')).toBeTruthy()
  expect(events.some((e) => e.capability === 'telemetry.exclusions')).toBe(false)
  await user.click(screen.getByRole('button', { name: '旧账排除原因' }))
  expect(await screen.findByText('已包含在日汇总中')).toBeTruthy()
  expect(screen.getByText('day')).toBeTruthy()
  expect(events.find((e) => e.capability === 'telemetry.reconcile')?.input.channel).toBeUndefined()
})

it('shows interrupted scans, pending generations and the last committed coverage', async () => {
  const { launch, user } = mount({
    'telemetry.health': {
      pending: 1,
      usage_available: true,
      quota_available: false,
      usage: { interrupted: true, rescan_required: true, coverage: 'partial', managed_profiles: 3 },
    },
  })
  await screen.findByText(/上次扫描可能中断/)
  expect(screen.getByText(/部分受管目录未能采集 · 3 个受管目录/)).toBeTruthy()
  expect(screen.getByText(/来源或代际已变化/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '同步 Codex' }))
  expect(launch).toHaveBeenCalledWith(
    expect.objectContaining({ fixed: true, input: { usage: true, quota: false } }),
  )
})

it('requires explicit quota-only confirmation and never requests unsupported scans', async () => {
  const { user, launch, events } = mount({
    'telemetry.health': {
      pending: 0,
      usage_available: false,
      quota_available: true,
      usage: {},
    },
  })
  await screen.findByText('当前无用量来源')
  expect(events.some((e) => e.capability === 'telemetry.sync')).toBe(false)
  await user.click(screen.getByRole('button', { name: '查询配额 Codex' }))
  expect(launch).toHaveBeenCalledWith(
    expect.objectContaining({ fixed: true, input: { usage: false, quota: true } }),
  )
})

it('keeps the outbox visible without an active collector', async () => {
  mount({ 'telemetry.health': { pending: 3, paused: 1, usage_available: false, quota_available: false } })
  await screen.findByText('其中 1 批暂停')
  expect(screen.queryByRole('button', { name: '同步 Codex' })).toBeNull()
})
