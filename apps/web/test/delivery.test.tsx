// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Action, Fields, Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { Delivery } from '../src/Delivery'

const local: Host = { id: 'hub', name: 'Studio', role: 'hub', online: true, last_seen: 1 }
const peer: Host = { id: 'worker', name: 'Worker', role: 'node', online: true, last_seen: 10 }
function action(
  id: string,
  app = '',
  effect: Action['capability']['effect'] = 'read',
  legacy = false,
): Action {
  return {
    plugin: 'example',
    app,
    instance: 'default',
    capability: {
      id,
      version: 1,
      title: id,
      description: '',
      resource: '',
      presentation: '',
      visibility: app ? 'public' : 'local',
      effect,
      output_schema: {},
      input_schema: legacy ? {} : { properties: { diagnostics: { type: 'boolean' } } },
    },
  }
}
const actions = [
  action('telemetry.health', 'codex'),
  action('telemetry.health', 'agy'),
  action('telemetry.sources'),
  action('telemetry.health', 'legacy', 'read', true),
  action('telemetry.sync', 'codex', 'refresh'),
  action('quota.query', 'agy', 'refresh'),
  action('telemetry.retry', 'agy', 'write'),
]
const usage = {
  node: 'hub',
  lane: 'usage',
  last_success: 120,
  checked: 130,
  pending: 4,
  paused: 3,
  unbound: 1,
  first_pending_at: 10,
  quarantined: 2,
  first_conflict_at: 15,
  staged: true,
  staged_records: 12,
  staged_replay: false,
  delivery_error: 'upgrade_hub',
}
const gateway = {
  node: 'worker',
  lane: 'gateway',
  pending: 5,
  disputed: 1,
  incompatible: 2,
  first_pending_at: 90,
}
const source = {
  node: 'worker',
  app: 'codex',
  channel: 'sessions',
  source: 'codex_session',
  rank: 2,
  raw_rows: 19,
  visible_rows: 15,
  detail_rows: 18,
  daily_rows: 1,
  observations: 0,
  excluded_rows: 4,
  first_at: 0,
  last_at: 123,
}
function setup(node = local, available = actions) {
  const user = userEvent.setup()
  const calls: { app: string; capability: string; input: Fields }[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const { capability, app, input } = JSON.parse(String(init.body))
    calls.push({ capability, app, input })
    const ok = (result: Fields) => Response.json({ status: 'ok', result })
    if (capability === 'telemetry.health' && input.diagnostics)
      return ok({ diagnostics: { items: app === 'codex' ? [usage, gateway] : [], has_more: false } })
    if (capability === 'telemetry.sources')
      return ok({ stamp: input.offset ? 'after' : 'before', has_more: input.offset === 0, items: [source] })
    throw Error('unexpected call')
  })
  const context = {
    local,
    nodes: [local, peer],
    snapshot: { node, nodes: [local, peer], plugins: [], bindings: [] },
    actions: available,
    api: apiClient('test', vi.fn()),
    launch: vi.fn(),
    conflicts: [],
    alternatives: [],
    switchTo: vi.fn(),
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={context}>
        <Delivery />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user, calls, launch: context.launch }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('reads only on demand, scopes the queue by application, and separates pauses, staged work and gateway rows', async () => {
  const { calls, user, launch } = setup()
  expect(calls).toEqual([])
  await user.click(screen.getByRole('button', { name: /本机数据维护/ }))
  await screen.findByText('争议批次暂停自动重试')
  expect(screen.getByText('1 批待传')).toBeTruthy()
  expect(screen.getByText(/暂停 3 批/)).toBeTruthy()
  expect(screen.getByText(/已隔离 2 条/)).toBeTruthy()
  expect(screen.getByText(/账本未确认新版字段 2 条/)).toBeTruthy()
  expect(screen.getByText(/争议批次涉及 1 条/)).toBeTruthy()
  expect(within(screen.getByLabelText('投递应用')).queryByText('legacy')).toBeNull()
  expect(calls).toHaveLength(2)
  await user.selectOptions(screen.getByLabelText('投递应用'), 'agy')
  await screen.findByText('当前应用尚无投递记录')
  expect(calls.at(-1)).toMatchObject({
    app: 'agy',
    capability: 'telemetry.health',
    input: { diagnostics: true, offset: 0 },
  })
  await user.click(screen.getByText('刷新投递状态'))
  await waitFor(() => expect(calls).toHaveLength(4))
  expect(new Set(calls.map((c) => c.capability))).toEqual(new Set(['telemetry.health', 'telemetry.sources']))
  expect(launch).not.toHaveBeenCalled()
})

it('keeps date boundaries exclusive, filters historical nodes, and notices ledger changes between pages', async () => {
  const { user, calls } = setup()
  await user.click(screen.getByRole('button', { name: /本机数据维护/ }))
  await screen.findByText('已排除 4 行')
  const panel = within(screen.getByRole('region', { name: '账本来源' }))
  expect(panel.getByText('18 明细 · 1 日汇总')).toBeTruthy()
  await user.click(panel.getByLabelText('下一页'))
  await screen.findByText(/翻页期间账本已变化/)
  await user.type(panel.getByLabelText('来源应用 ID'), 'agy')
  await user.type(panel.getByLabelText('来源节点 ID'), 'old')
  fireEvent.change(panel.getByLabelText('起始日期'), { target: { value: '2024-01-10' } })
  fireEvent.change(panel.getByLabelText(/截止日期/), { target: { value: '2024-01-10' } })
  await user.click(panel.getByText('查询来源'))
  await screen.findByText(/结束日期须晚于起始日期/)
  expect(calls).toHaveLength(3)
  fireEvent.change(panel.getByLabelText(/截止日期/), { target: { value: '2024-01-12' } })
  await user.click(panel.getByText('查询来源'))
  await waitFor(() =>
    expect(calls.at(-1)).toMatchObject({
      capability: 'telemetry.sources',
      input: {
        node: 'old',
        app: 'agy',
        from: new Date('2024-01-10T00:00:00').getTime() / 1000,
        to: new Date('2024-01-12T00:00:00').getTime() / 1000,
        offset: 0,
      },
    }),
  )
  expect(screen.queryByText(/翻页期间账本已变化/)).toBeNull()
})

it('does not load diagnostics on peers or when an implementation offers only legacy or mutating operations', () => {
  expect(setup(peer).calls).toEqual([])
  expect(screen.queryByRole('button')).toBeNull()
  cleanup()
  expect(
    setup(local, [action('telemetry.sources', '', 'write'), action('telemetry.health', 'agy', 'read', true)])
      .calls,
  ).toEqual([])
  expect(screen.queryByRole('button')).toBeNull()
})
