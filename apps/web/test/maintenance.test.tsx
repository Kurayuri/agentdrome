// @vitest-environment jsdom
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import type { Action, Fields, Host, Request } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { Delivery } from '../src/Delivery'
import {
  maintenanceId,
  maintenanceInput,
  validImpact,
  type Scope,
  type Impact,
} from '../src/ledger/maintenance'

const home: Host = { id: 'hub', name: 'Studio', role: 'hub', online: true, last_seen: 5 }
const worker: Host = { id: 'peer', name: 'Worker', role: 'node', online: true, last_seen: 5 }
const action: Action = {
  plugin: 'telemetry',
  app: '',
  instance: 'default',
  capability: {
    id: maintenanceId,
    title: '维护账本',
    version: 1,
    effect: 'write',
    visibility: 'local',
    resource: 'ledger',
    description: '',
    input_schema: {},
    output_schema: {},
    presentation: '',
  },
}
const scope: Scope = {
  node: 'historical',
  app: 'codex',
  mode: 'compact',
  channel: 'sessions',
  retain_days: 30,
  from: Date.UTC(2024, 1, 28) / 1000,
  to: Date.UTC(2024, 2, 1) / 1000,
}
const zero = {
  requests: 0,
  input: 0,
  output: 0,
  cache_read: 0,
  cache_write: 0,
  recorded_usd: '0',
  estimated_usd: '0',
  cost_usd: '0',
  unknown_requests: 0,
  unknown_token_requests: 0,
}
const totals = {
  ...zero,
  requests: 14,
  input: 280,
  output: 47,
  cache_read: 25,
  cache_write: 6,
  unknown_requests: 1,
  recorded_usd: '1.125',
  estimated_usd: '0.000000000000000001',
  cost_usd: '1.125000000000000001',
}
function plan(input: Scope): Impact {
  return {
    ...input,
    safe: true,
    verified: false,
    reason: '',
    details: 10,
    days: 1,
    observations: 8,
    receipt: 'a'.repeat(64),
    ledger_snapshot: 'b'.repeat(32),
    before: totals,
    rollups: input.mode === 'compact' ? 3 : 0,
    after: input.mode === 'compact' ? totals : zero,
  }
}

function setup(options: { node?: Host; actions?: Action[]; change?: Fields; confirm?: () => Response } = {}) {
  const user = userEvent.setup()
  const calls: Fields[] = []
  let last: Impact
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    if (url.endsWith('/invoke') && body.capability === maintenanceId) {
      last = plan(body.input)
      return Response.json({
        status: 'preview',
        operation_id: 'op' + calls.length,
        result: { ...last, ...options.change },
      })
    }
    if (url.endsWith('/confirm'))
      return options.confirm?.() ?? Response.json({ status: 'ok', result: { ...last, verified: true } })
    throw Error('Unexpected request')
  })
  const dashboard = {
    api: apiClient('test', vi.fn()),
    local: home,
    nodes: [home, worker],
    actions: options.actions ?? [action],
    snapshot: { node: options.node ?? home, nodes: [home, worker], plugins: [], bindings: [] },
    switchTo: vi.fn(),
    alternatives: [],
    conflicts: [],
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  function Console({ plugin }: { plugin?: string }) {
    const [request, launch] = useState<Request>()
    const actions = plugin ? [{ ...action, plugin }] : dashboard.actions
    return (
      <QueryClientProvider client={client}>
        <Workspace.Provider value={{ ...dashboard, actions, launch }}>
          <Delivery />
          {request && <ActionDialog request={request} onClose={() => launch(undefined)} />}
        </Workspace.Provider>
      </QueryClientProvider>
    )
  }
  const view = render(<Console />)
  async function fill() {
    await user.click(screen.getByRole('button', { name: /本机数据维护/ }))
    await user.click(screen.getByRole('button', { name: '压缩或清理账本' }))
    const dialog = within(screen.getByRole('dialog'))
    expect(dialog.getByText(/先备份本机账本/)).toBeTruthy()
    await user.selectOptions(dialog.getByLabelText('处理方式'), 'compact')
    await user.selectOptions(dialog.getByLabelText('渠道'), 'sessions')
    await user.type(dialog.getByLabelText('来源节点 ID'), 'historical')
    await user.type(dialog.getByLabelText('来源应用 ID'), 'codex')
    fireEvent.change(dialog.getByLabelText('UTC 起始日'), { target: { value: '2024-02-28' } })
    fireEvent.change(dialog.getByLabelText(/UTC 截止日/), { target: { value: '2024-03-01' } })
    expect(calls).toEqual([])
    await user.click(dialog.getByText('预览影响'))
    return dialog
  }
  return { user, calls, fill, rebind: (plugin: string) => view.rerender(<Console plugin={plugin} />) }
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('uses a UTC half-open interval and protects whole recent days, even across a leap day', () => {
  const now = Date.UTC(2025, 0, 2, 23, 59)
  const input = (overrides: Fields) => {
    const data = new FormData()
    for (const [key, value] of Object.entries({
      ...scope,
      from: '2024-01-01',
      to: '2025-01-01',
      retain_days: 1,
      ...overrides,
    }))
      data.set(key, String(value))
    return () => maintenanceInput(data, now)
  }
  expect(input({})()).toEqual({
    ...scope,
    from: Date.UTC(2024, 0, 1) / 1000,
    to: Date.UTC(2025, 0, 1) / 1000,
    retain_days: 1,
  })
  for (const invalid of [
    { mode: 'all' },
    { app: ' ' },
    { node: '' },
    { channel: 'quota' },
    { from: '2024-02-30' },
    { from: '2025-01-01' },
    { from: '2023-12-31' },
    { to: '2025-01-02' },
    { retain_days: 0 },
    { retain_days: 1.1 },
    { retain_days: 2 },
  ])
    expect(input(invalid)).toThrow()
})

it('rejects drift, rounded totals and a mismatched completion receipt', () => {
  const preview = plan(scope)
  expect(validImpact(preview, scope)).toBe(true)
  const done = { ...preview, verified: true }
  expect(validImpact(done, scope, preview)).toBe(true)
  for (const invalid of [
    { mode: 'purge' },
    { channel: 'gateway' },
    { node: 'other' },
    { from: 0 },
    { retain_days: 365 },
    { reason: 'no_matches' },
    { rollups: 10 },
    { days: -1 },
    { verified: true },
    { observations: NaN },
    { ledger_snapshot: 'bad' },
    { after: { ...totals, cache_write: 7 } },
    { after: { ...totals, cost_usd: '1.125' } },
    { before: { ...totals, input: Number.MAX_SAFE_INTEGER + 1 } },
  ])
    expect(validImpact({ ...preview, ...invalid }, scope)).toBe(false)
  for (const changed of [
    { verified: false },
    { receipt: 'f'.repeat(64) },
    { ledger_snapshot: 'a'.repeat(32) },
    { observations: 0 },
  ])
    expect(validImpact({ ...done, ...changed }, scope, preview)).toBe(false)
  const purge = { ...scope, mode: 'purge' } as const
  expect(validImpact({ ...plan(purge), after: totals }, purge)).toBe(false)
})

it('previews on the local ledger, renders exact costs and invalidates the previous scope when editing', async () => {
  const { user, calls, fill } = setup()
  const dialog = await fill()
  expect(calls).toEqual([{ node: 'hub', capability: maintenanceId, instance: 'default', input: scope }])
  expect(dialog.getByText('保留 8 条')).toBeTruthy()
  expect(dialog.getAllByText(totals.cost_usd)).toHaveLength(2)
  const confirm = dialog.getByText('确认压缩') as HTMLButtonElement
  expect(confirm.disabled).toBe(true)
  await user.click(dialog.getByRole('checkbox'))
  expect(confirm.disabled).toBe(false)
  await user.click(dialog.getByText('修改范围'))
  await user.selectOptions(dialog.getByLabelText('处理方式'), 'purge')
  await user.selectOptions(dialog.getByLabelText('渠道'), 'gateway')
  await user.click(dialog.getByText('预览影响'))
  expect(calls[1].input).toEqual({ ...scope, mode: 'purge', channel: 'gateway' })
  const purge = dialog.getByText('确认清理') as HTMLButtonElement
  expect(purge.disabled).toBe(true)
  await user.click(dialog.getByRole('checkbox'))
  await user.click(purge)
  await dialog.findByText(/账本回读校验通过/)
  expect(calls).toHaveLength(3)
  expect(calls[2]).toEqual({ node: 'hub', operation_id: 'op2' })
  expect(dialog.queryByText('确认清理')).toBeNull()
})

it('never offers confirmation on an unsafe scope or stale binding', async () => {
  const rejected = setup({ change: { safe: false, reason: 'legacy_overlap' } })
  const dialog = await rejected.fill()
  expect(dialog.getByText(/旧账本存在交叠/)).toBeTruthy()
  expect(dialog.queryByText('确认压缩')).toBeNull()
  expect(rejected.calls).toHaveLength(1)
  cleanup()
  const active = setup()
  const opened = await active.fill()
  await active.user.click(opened.getByRole('checkbox'))
  active.rebind('other')
  expect(opened.getByText(/本机账本或绑定已变化/)).toBeTruthy()
  active.rebind(action.plugin)
  expect(opened.queryByText('确认压缩')).toBeNull()
  expect(active.calls).toHaveLength(1)
})

it('consumes a stale operation once and requires a new preview after the host refuses it', async () => {
  const { user, calls, fill } = setup({
    confirm: () => Response.json({ error: { code: 'conflict' } }, { status: 409 }),
  })
  const dialog = await fill()
  await user.click(dialog.getByRole('checkbox'))
  await user.click(dialog.getByText('确认压缩'))
  expect(dialog.getByText(/请重新预览/)).toBeTruthy()
  expect(dialog.queryByRole('checkbox')).toBeNull()
  expect(dialog.queryByText('确认压缩')).toBeNull()
  expect(calls).toHaveLength(2)
})

it('does not submit an expired preview after the browser has been asleep', async () => {
  const { user, calls, fill } = setup()
  const dialog = await fill()
  await user.click(dialog.getByRole('checkbox'))
  vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 130000)
  await user.click(dialog.getByText('确认压缩'))
  expect(dialog.getByText(/预演已过期/)).toBeTruthy()
  expect(calls).toHaveLength(1)
})

it('does not retry or display success if confirmation is lost or inconsistent', async () => {
  const { user, calls, fill } = setup({
    confirm: () =>
      Response.json({ status: 'ok', result: { ...plan(scope), verified: true, receipt: 'd'.repeat(64) } }),
  })
  const dialog = await fill()
  await user.click(dialog.getByRole('checkbox'))
  await user.click(dialog.getByText('确认压缩'))
  expect(dialog.getByText(/系统不会自动重试/)).toBeTruthy()
  expect(dialog.queryByText('确认压缩')).toBeNull()
  expect(dialog.queryByText(/校验通过/)).toBeNull()
  expect(calls).toHaveLength(2)
})

it('does not offer maintenance on peers or for non-local or non-writing capabilities', () => {
  for (const options of [
    { node: worker },
    { actions: [{ ...action, capability: { ...action.capability, visibility: 'public' as const } }] },
    { actions: [{ ...action, capability: { ...action.capability, effect: 'read' as const } }] },
  ]) {
    expect(setup(options).calls).toEqual([])
    expect(screen.queryByRole('button')).toBeNull()
    cleanup()
  }
})
