// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import { Workspace } from '../src/dashboard'
import type { Action, Fields, Host } from '../src/contracts'
import Analysis from '../src/analysis/Analysis'
import { dateRange, day, intersection, stamp } from '../src/analysis/dates'
import { normalize } from '../src/analysis/display'
import { drillInput } from '../src/analysis/Rankings'
import { valueAt, views } from '../src/analysis/views'
import { knownCost } from '../src/analysis/data'

const host: Host = { id: 'home', name: 'Studio', role: 'hub', online: true, last_seen: 1 }
function action(id: string): Action {
  const keys = ['from', 'to', 'instance', 'model', 'node', 'app', 'account_ref', 'provider', 'display', 'kind']
  if (id === 'analysis.usage') keys.push('source')
  return {
    app: '',
    instance: 'default',
    plugin: 'unit',
    capability: {
      id,
      title: id,
      version: 1,
      visibility: 'public',
      effect: 'read',
      resource: '',
      description: '',
      presentation: 'dashboard',
      output_schema: id === 'telemetry.history' ? { type: 'object', required: ['records', 'has_more'] } : {},
      input_schema: { properties: {
        ...Object.fromEntries(keys.map((k) => [k, {}])),
        channel: { type: 'string', enum: ['sessions', 'gateway'] },
      } },
    },
  }
}

function extension(query: string, path = 'requests', type = 'cards') {
  const report = action('report.sample')
  report.capability.output_schema['x-presentation'] = {
    version: 1,
    views: [
      {
        id: 'current',
        title: '合成视图',
        placement: 'analysis',
        query,
        input: { node: 'untrusted', url: 'unspecified' },
        components: [{ title: '扩展样例', type, fields: [{ path, label: '扩展值' }] }],
      },
    ],
  }
  return report
}

const zero = {
  requests: 0,
  input: 0,
  output: 0,
  cache_read: 0,
  cache_write: 0,
  cost_usd: '0',
  estimated_usd: '0',
  recorded_usd: '0',
  unknown_requests: 0,
  unknown_token_requests: 0,
}
const total = {
  ...zero,
  requests: 2,
  input: 20,
  cache_read: 30,
  cache_write: 10,
  unknown_requests: 1,
  cost_usd: '0.001',
}
const missing = { samples: 0, average: null, coverage: 0 }
const performance = {
  requests: 2,
  known_status: 1,
  failed: 0,
  failure_rate: 0,
  status_coverage: 0.5,
  latency_ms: { samples: 1, average: 0, coverage: 0.5 },
  first_token_ms: missing,
  interval_ms: missing,
}
const entry = {
  id: 'abc',
  app: 'codex',
  node: 'edge',
  model: 'm',
  provider: 'example',
  at: 1000,
  source: 'test',
  cost_kind: 'estimate',
  ...total,
}
const curve = {
  node: 'edge',
  app: 'codex',
  provider: 'example',
  point_count: 2,
  label: '双周',
  key: 'fortnight',
  unit: '%',
  points: [
    { at: 1, percent: 8 },
    { at: 61, percent: 10 },
  ],
  current: {
    from: 1,
    to: 62,
    reset_at: 4000,
    samples: 2,
    first_at: 1,
    last_at: 61,
    last_percent: 10,
    peak_percent: 10,
    percent_per_hour: 120,
    exhausted_at: 2761,
    cost: total,
    reason: null,
  },
  previous: {
    from: 0,
    to: 1,
    reset_at: 1,
    samples: 1,
    first_at: 0,
    last_at: 0,
    last_percent: 4,
    peak_percent: 4,
    reason: '周期已结束',
    cost: null,
  },
}
function setup(extra: Action[] = [], quotaSeries: Fields[] = [curve], billing = total, hidden = billing) {
  const user = userEvent.setup()
  const stats = { total: billing, performance, details: billing, daily: zero }
  const calls: { capability: string; input: Fields }[] = []
  const actions = ['analysis.usage', 'telemetry.summary', 'telemetry.history', 'analysis.quota']
    .map(action)
    .concat(extra)
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const { capability, input } = JSON.parse(String(init.body))
    calls.push({ capability, input })
    const result: Fields = {
      'analysis.usage': {
        ...stats,
        ...(input.display ? { hidden_count: 1, hidden_total: hidden } : {}),
        unbucketed: zero,
        trend: [{ ...stats, from: input.from, to: input.from + day }],
        groups: input.group_by === 'provider'
          ? [
              { ...stats, label: 'edge / codex / work', filter: { node: 'edge', app: 'codex', provider_ref: 'work' } },
              { ...stats, label: 'raw', filter: { unbound_provider: 'raw' } },
            ]
          : [{ ...stats, label: 'm', filter: { model: 'm' } }],
        group_count: input.group_by === 'provider' ? 2 : 1,
        has_more: false,
      },
      'telemetry.history': { records: [entry], has_more: false },
      'telemetry.summary': { ...billing, groups: [{ ...billing, model: 'm' }] },
      'analysis.quota': {
        as_of: 62,
        series: quotaSeries,
        series_count: quotaSeries.length,
        failed_observations: 2,
        has_more: false,
      },
    }
    if (!Object.hasOwn(result, capability)) throw Error('Unexpected read')
    return Response.json({ status: 'ok', result: result[capability] })
  })
  const dashboard = {
    api: apiClient('test', vi.fn()),
    snapshot: { node: host, nodes: [host], plugins: [], bindings: [] },
    local: host,
    nodes: [host],
    actions,
    conflicts: [],
    alternatives: [],
    launch: vi.fn(),
    switchTo: vi.fn(),
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={dashboard}>
        <Analysis />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  const choose = (name: string) =>
    user.selectOptions(screen.getByRole('combobox', { name: '报表视图' }), name)
  return { user, choose, calls, actions }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  localStorage.clear()
})

it('keeps a fixed UTC offset, exclusive end and clipped weekly buckets', () => {
  const range = dateRange('2024-02-29', '2024-03-01', 345)!
  expect(range.from).toBe(Date.parse('2024-02-28T18:15:00Z') / 1000)
  expect(range.to - range.from).toBe(day * 2)
  expect(stamp(range.from, 345)).toBe('2024-02-29 00:00:00')
  expect(intersection(range, { from: 0, to: range.from + day })).toEqual({
    from: range.from,
    to: range.from + day,
  })
  expect(dateRange('2025-02-29', '2025-03-01', 0)).toBeNull()
  expect(dateRange('2026-01-02', '2026-01-01', 0)).toBeNull()
  expect(knownCost(zero)).toBe('—')
  expect(knownCost({ ...zero, requests: 1, unknown_requests: 1 })).toBe('未计价')
  expect(knownCost({ ...zero, requests: 1 })).toBe('$0.00')
})

it('checks the reviewed contract, dependency, field set and fallback renderer', () => {
  for (const id of [
    'telemetry.sync',
    'quota.query',
    'usage.collect',
    'telemetry.quota_refresh',
    'provider.probe',
    'account.refresh',
    'report.sample',
  ]) {
    expect(views([extension(id), action(id)])[0].query).toBeUndefined()
  }
  const ok = action('telemetry.summary')
  const declaration = extension('telemetry.summary', 'requests', 'unrecognized')
  expect(views([declaration, ok])[0].sections[0].type).toBe('table')
  expect(views([declaration])[0].reason).toContain('缺少')
  for (const patch of [
    { visibility: 'local' },
    { version: 2 },
    { effect: 'refresh' },
    { effect: 'write' },
  ] as const) {
    const other = { ...ok, capability: { ...ok.capability, ...patch } }
    expect(views([declaration, other])[0].query).toBeUndefined()
  }
  for (const field of ['constructor', '__proto__', 'token', 'private.url']) {
    expect(views([extension('telemetry.summary', field), ok])[0].query).toBeUndefined()
  }
  expect(valueAt({ row: { text: 'ok' } }, 'row.text')).toBe('ok')
  expect(valueAt({}, 'toString')).toBeNull()
  expect(drillInput({ node: 'other' }, { node: 'home' })).toBeNull()
  expect(drillInput({ channel: 'gateway' }, {})).toBeNull()
  expect(drillInput({ account_ref: 'a' }, {})).toBeNull()
  const filters = { provider_ref: { type: 'string' }, unbound_provider: { type: 'string' } }
  expect(drillInput({ provider: 'legacy' }, {}, filters)).toBeNull()
  expect(drillInput({ provider_ref: 'a' }, {}, filters)).toBeNull()
  expect(drillInput({ unbound_provider: 'p', provider_ref: 'a', node: 'n', app: 'app' }, {}, filters)).toBeNull()
  expect(drillInput({ provider_ref: 'a', node: 'n', app: 'app' }, { node: 'other' }, filters)).toBeNull()
  expect(drillInput({ app: 'codex', model: 'm' }, { app: 'codex' })).toEqual({ app: 'codex', model: 'm' })
})

it.each([true, false])('keeps provider ownership drills precise across ledger versions (supported %s)', async (supported) => {
  const { actions, calls, user } = setup()
  if (supported) {
    const fields = actions.find((a) => a.capability.id === 'telemetry.history')!.capability.input_schema.properties!
    fields.provider_ref = { type: 'string' }
    fields.unbound_provider = { type: 'string' }
  }
  await user.click(screen.getByRole('button', { name: '筛选报表' }))
  const modal = within(screen.getByRole('dialog'))
  await user.type(modal.getByLabelText('供应商或引用'), 'raw')
  await user.click(modal.getByRole('button', { name: '应用筛选' }))
  await user.selectOptions(screen.getByLabelText('分组方式'), 'provider')
  const bound = within((await screen.findByText('edge / codex / work')).closest('tr')!)
  const raw = within(screen.getByText('raw', { selector: 'strong' }).closest('tr')!)
  if (!supported) {
    expect(bound.getByText('无法精确下钻')).toBeTruthy()
    expect(raw.getByText('无法精确下钻')).toBeTruthy()
    expect(bound.queryByRole('button', { name: '查看记录' })).toBeNull()
    expect(raw.queryByRole('button', { name: '查看记录' })).toBeNull()
    return
  }
  const last = () => calls.filter((c) => c.capability === 'telemetry.history').at(-1)?.input
  await user.click(bound.getByRole('button', { name: '查看记录' }))
  expect(last()).toMatchObject({ provider: 'raw', provider_ref: 'work', node: 'edge', app: 'codex' })
  expect(last()).not.toHaveProperty('unbound_provider')
  await user.click(raw.getByRole('button', { name: '查看记录' }))
  expect(last()).toMatchObject({ provider: 'raw', unbound_provider: 'raw' })
  expect(last()).not.toHaveProperty('provider_ref')
})

it('renders approved views without invoking the presenter or forwarding its input', async () => {
  const { calls, choose } = setup([extension('telemetry.summary')])
  await choose('合成视图 · unit')
  expect(await screen.findByText('扩展样例')).toBeTruthy()
  const call = calls.at(-1)!
  expect(call.capability).toBe('telemetry.summary')
  expect(Object.keys(call.input).sort()).toEqual(['from', 'to'])
  expect(calls.some((c) => c.capability === 'report.sample')).toBe(false)
})

const amounts = [
  { unknown: 2, cost: '0', label: '未计价', summary: '未计价', maximum: '—' },
  { unknown: 0, cost: '0', label: '$0.00', summary: '$0.00', maximum: '$0.00' },
  { unknown: 1, cost: '0', label: '$0.00', summary: '$0.00 · 1 次费用未知', maximum: '$0.00' },
  { unknown: 1, cost: '0.01', label: '$0.01', summary: '$0.01 · 1 次费用未知', maximum: '$0.01' },
]

function hideModel() {
  localStorage.setItem(
    'agentdrome.report-layout.v1.home',
    JSON.stringify({ view: 'exact', models: [{ id: 'hidden', hidden: true }] }),
  )
}

it('does not apply the overall price coverage to an unpriced hidden subset', async () => {
  hideModel()
  setup([], [], total, { ...zero, requests: 1, unknown_requests: 1 })
  expect(await screen.findByText('已隐藏 1 组，包含 1 次请求 · 未计价')).toBeTruthy()
  expect(screen.getByText('$0.001', { selector: 'dd' })).toBeTruthy()
})

it.each(amounts)('distinguishes unknown and zero charges in reports ($summary)', async ({
  unknown, cost, label, summary, maximum,
}) => {
  hideModel()
  const billing = { ...total, unknown_requests: unknown, cost_usd: cost, estimated_usd: cost }
  const series = { ...curve, current: { ...curve.current, cost: billing } }
  const { user, choose } = setup([], [series], billing)
  expect(await screen.findByText('已隐藏 1 组，包含 2 次请求 · ' + summary)).toBeTruthy()
  const heading = screen.getByText('已知费用', { selector: 'dt' }).parentElement!
  const row = screen.getByText('m', { selector: 'strong' }).closest('tr')!
  const title = unknown === 2 ? null : cost
  expect(within(heading).getByText(label).getAttribute('title')).toBe(title)
  expect(within(row).getByText(label).getAttribute('title')).toBe(title)
  await user.selectOptions(screen.getByLabelText('趋势指标'), 'cost')
  expect(screen.getByText('最高 ' + maximum)).toBeTruthy()
  const day = screen.getByRole('button', { name: (name) => name.endsWith(' · ' + summary) })
  expect(day.getAttribute('data-level')).toBe(unknown === 2 ? 'unknown' : cost === '0' ? '0' : '4')
  await choose('quota')
  const cycle = (await screen.findByText('本周期')).closest('tr')!
  expect(within(cycle).getByText(label).getAttribute('title')).toBe(title)
})

it.each(amounts)('applies pricing coverage to extension cards and charts ($summary)', async ({
  unknown, cost, summary,
}) => {
  const presenter = action('report.sample')
  presenter.capability.output_schema['x-presentation'] = {
    version: 1,
    views: ['telemetry.summary', 'analysis.usage'].map((query, index) => ({
      id: query,
      title: query,
      placement: 'analysis',
      query,
      components: [
        { title: '金额', type: 'cards', fields: [
          { label: '估算', path: index ? 'details.estimated_usd' : 'estimated_usd', format: 'usd' },
          ...(index ? [{ label: '日汇总', path: 'daily.recorded_usd', format: 'usd' }] : []),
        ] },
        { title: '分组', type: 'chart', rows: 'groups', fields: [
          { label: '分组名称', path: index ? 'label' : 'model' },
          { label: '分组小计', path: index ? 'total.cost_usd' : 'cost_usd', format: 'usd' },
        ] },
      ],
    })),
  }
  const billing = { ...total, unknown_requests: unknown, cost_usd: cost, estimated_usd: cost }
  const { choose } = setup([presenter], [], billing)
  for (const query of ['telemetry.summary', 'analysis.usage']) {
    await choose(query + ' · unit')
    expect((await screen.findAllByText(summary)).length).toBe(2)
    if (query === 'analysis.usage') expect(screen.getByText('—', { selector: 'dd' })).toBeTruthy()
    const meter = screen.queryByRole('meter', { name: '分组小计' })
    if (unknown === 2) expect(meter).toBeNull()
    else expect(meter?.getAttribute('value')).toBe(cost)
  }
})

it('explains blocked presentations without running their declared query', async () => {
  const { calls, choose } = setup([extension('usage.collect'), action('usage.collect')])
  await choose('合成视图 · unit')
  expect(await screen.findByText(/未获控制台自动读取/)).toBeTruthy()
  expect(calls.some((c) => c.capability === 'usage.collect')).toBe(false)
})

it('does not broaden a source-filtered report when the history reader is older', async () => {
  const { calls, user } = setup()
  await screen.findAllByText('50%')
  await user.click(screen.getByRole('button', { name: '筛选报表' }))
  const modal = within(screen.getByRole('dialog'))
  await user.type(modal.getByLabelText('计量来源 ID'), 'grok_session')
  const previous = calls.length
  await user.click(modal.getByRole('button', { name: '应用筛选' }))
  await screen.findByText(/当前账本不支持计量来源筛选/)
  expect(calls.length).toBeGreaterThan(previous)
  for (const call of calls.slice(previous)) {
    expect(call).toMatchObject({ capability: 'analysis.usage', input: { source: 'grok_session' } })
  }
})

it.each([true, false])('shows gateway scope and never drills down to session history (supported %s)', async (supported) => {
  const { user, actions, calls } = setup()
  if (!supported) delete actions.find((a) => a.capability.id === 'telemetry.history')!.capability.input_schema.properties!.channel
  await user.click(screen.getByRole('button', { name: '筛选报表' }))
  const modal = within(screen.getByRole('dialog'))
  await user.selectOptions(modal.getByLabelText('用量来源'), 'gateway')
  await user.type(modal.getByLabelText('实例'), 'managed_cli')
  expect(modal.getByText(/managed_cli 表示受管 CLI/)).toBeTruthy()
  calls.length = 0
  await user.click(modal.getByRole('button', { name: '应用筛选' }))
  await screen.findByText(/其他设备的本机代理用量留在各自账本/)
  expect(screen.getByText(/受管 CLI（具名实例未知）/)).toBeTruthy()
  if (!supported) await screen.findByText(/当前账本不支持单独查询网关明细/)
  const history = calls.filter((c) => c.capability === 'telemetry.history')
  expect(history.length).toBe(supported ? 1 : 0)
  expect(calls.some((c) => c.capability === 'analysis.usage')).toBeTruthy()
  for (const { input } of calls) expect(input).toMatchObject({ channel: 'gateway', instance: 'managed_cli' })
})

it('uses the same filters for totals and history, keeping tier, outcome and effort filters local to drilldown', async () => {
  const { calls, user } = setup()
  expect((await screen.findAllByText('50%')).length).toBeGreaterThan(0)
  await user.click(screen.getByRole('button', { name: '筛选报表' }))
  const modal = within(screen.getByRole('dialog'))
  fireEvent.change(modal.getByLabelText('开始日期'), { target: { value: '2024-02-29' } })
  fireEvent.change(modal.getByLabelText('结束日期'), { target: { value: '2024-03-01' } })
  await user.selectOptions(modal.getByLabelText('固定时区'), '345')
  await user.type(modal.getByLabelText('账号引用'), 'a')
  await user.click(modal.getByRole('button', { name: '应用筛选' }))
  expect(modal.getByRole('alert').textContent).toContain('同时选择')
  await user.type(modal.getByLabelText('来源节点'), 'edge')
  await user.type(modal.getByLabelText('应用', { exact: true }), 'codex')
  await user.click(modal.getByRole('button', { name: '应用筛选' }))
  const base = dateRange('2024-02-29', '2024-03-01', 345)!
  const button = await screen.findByRole('button', { name: /2024-02-29 · 2/ })
  await user.click(button)
  await user.type(screen.getByLabelText('服务等级'), 'priority')
  await user.type(screen.getByLabelText('推理强度'), 'high')
  await user.type(screen.getByLabelText('请求状态'), 'success')
  await user.click(screen.getByRole('button', { name: '筛选列表' }))
  const last = (name: string) => calls.filter((c) => c.capability === name).at(-1)?.input
  const filters = { node: 'edge', app: 'codex', account_ref: 'a' }
  expect(last('analysis.usage')).toMatchObject({ ...base, ...filters })
  expect(last('analysis.usage')).not.toHaveProperty('status')
  expect(last('telemetry.history')).toMatchObject({
    ...filters,
    from: base.from,
    to: base.from + day,
    tier: 'priority',
    effort: 'high',
    status: 'success',
  })
  expect(last('telemetry.history')).not.toHaveProperty('utc_offset_minutes')
})

it('keeps missing latency distinct from measured zero and displays coverage and historical forecasts', async () => {
  const { calls, choose } = setup()
  await choose('performance')
  expect((await screen.findAllByText('0 ms')).length).toBe(2)
  expect(screen.getAllByText('1 个样本 · 50%').length).toBe(2)
  expect(screen.getAllByText('0 个样本 · 0%').length).toBe(4)
  await choose('quota')
  expect(await screen.findByText(/预计耗尽/)).toBeTruthy()
  expect(screen.getByText('120 个百分点')).toBeTruthy()
  expect(screen.getByText(/不预测 · 周期已结束/)).toBeTruthy()
  expect(screen.getByText(/缺少身份依据/)).toBeTruthy()
  expect(calls.filter((c) => c.capability.includes('quota')).map((c) => c.capability)).toEqual([
    'analysis.quota',
  ])
})

it('lets a restored quota binding and its older interval be selected independently', async () => {
  const restored = { ...curve, target_v2: { id: 'p', account_ref: 'a', revision: 'r' } }
  const prior = { ...restored, current: null, replaced_at: 20 }
  const { user, choose } = setup([], [restored, prior])
  await choose('quota')
  const select = await screen.findByRole('combobox', { name: /选择曲线/ })
  const [first, second] = within(select).getAllByRole('option') as HTMLOptionElement[]
  expect(first.value).not.toBe(second.value)
  expect(second.textContent).toContain('换绑前')
  await user.selectOptions(select, second)
  expect(screen.getByText(/目标已于.*换绑/)).toBeTruthy()
  expect(screen.queryByText(/预计耗尽/)).toBeNull()
  expect(screen.queryByText(/最近一次重置后/)).toBeNull()
  await user.selectOptions(select, first)
  expect(screen.getByText(/预计耗尽/)).toBeTruthy()
})

it('keeps presentation settings separate from query inputs and validates bounded maps and transforms', () => {
  const d = normalize({
    view: 'custom',
    candidate: true,
    models: [{ id: 'm', name: 'X', order: 0 }],
    rules: [{ kind: 'glob', pattern: 'm*', target: 'm' }],
    channel: 'gateway',
  })
  expect(d).not.toHaveProperty('channel')
  expect(d.models?.[0]).toEqual({ id: 'm', name: 'X', order: 0 })
  expect(() => normalize({ view: 'custom', rules: [] })).toThrow()
  expect(() => normalize({ view: 'exact', models: [{ id: 'a' }, { id: ' a ' }] })).toThrow()
  expect(() => normalize({ view: 'custom', rules: [{ kind: 'keepSegments', pattern: '0' }] })).toThrow()
  expect(() => normalize({ view: 'custom', rules: [{ kind: 'stripSuffix', pattern: 'a,' }] })).toThrow()
})
