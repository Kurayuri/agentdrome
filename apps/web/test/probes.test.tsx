// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import { discover, type Host, type Plugin, type Snapshot } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { ProbeJobs } from '../src/ProbeJobs'
import { checks, type ProbeKind } from '../src/probes'
import { time } from '../src/ui'

const home: Host = { id: 'local', name: 'Studio', role: 'hub', online: true, last_seen: 1 }
const at = 1718000000
const plan = {
  kind: 'kicker',
  model: 'synthetic-model',
  every: 60,
  max_runs: 4,
  cost_microusd: 1,
  daily_microusd: 1234567,
}

function off(kind: ProbeKind) {
  return {
    kind, enabled: false, config: null, last_checked_at: null, last_attempt_at: null,
    next_check_at: null, reserved_microusd: 0, runs_today: 0,
  }
}

function event(id: string, status: string, reason = '') {
  return {
    id, kind: 'kicker', started_at: at, finished_at: at + 5,
    status, reason, reserved_microusd: 0,
  }
}

const empty = { jobs: [off('kicker'), off('lmfpd')], history: [], day: 'UTC', unit: 'microusd' }
const armed = {
  ...empty,
  jobs: [
    {
      ...off('kicker'), enabled: true, config: plan, runs_today: 1, reserved_microusd: 1,
      last_checked_at: at, last_attempt_at: at - 60, next_check_at: at + 60,
    },
    { ...off('lmfpd'), last_attempt_at: at - 5, runs_today: 2, reserved_microusd: 64000 },
  ],
  history: [
    event('1', 'skipped', 'budget_exhausted'),
    { ...event('2', 'unknown', 'interrupted'), reserved_microusd: 1 },
    { ...event('3', 'inconclusive', 'low_confidence'), kind: 'lmfpd', reserved_microusd: 32000 },
    { ...event('4', 'running'), finished_at: null, reserved_microusd: 1 },
  ],
}

function plugin(kind: ProbeKind, enabled: boolean): Plugin {
  return {
    builtin: true, enabled, status: enabled ? 'ready' : 'disabled',
    manifest: {
      id: kind, name: kind, description: '', version: '1', protocol: 1, requires: [], permissions: [],
      apps: ['codex'], instances: ['default'],
      capabilities: [{
        id: checks[kind].capability, version: 1, title: kind, description: '', resource: '', presentation: '',
        visibility: 'local', effect: 'read', input_schema: {}, output_schema: {},
      }],
    },
  }
}

function setup(result: unknown = empty, remote = false) {
  const user = userEvent.setup()
  const requests: unknown[] = []
  const launch = vi.fn()
  const snapshot: Snapshot = {
    node: remote ? { ...home, id: 'worker', role: 'node' } : home,
    nodes: [home], plugins: [plugin('kicker', true), plugin('lmfpd', false)], bindings: [],
  }
  let reply = result
  vi.stubGlobal('fetch', async (url: string, options: RequestInit) => {
    requests.push({ url, method: options.method, data: JSON.parse(String(options.body)) })
    if (reply === null) {
      return Response.json({ error: { code: 'invalid_request', message: 'private-failure' } }, { status: 400 })
    }
    return Response.json({ status: 'ok', result: reply })
  })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={{
        local: home, snapshot, nodes: [home], ...discover(snapshot, !remote),
        api: apiClient('temporary', vi.fn()), launch, switchTo: vi.fn(),
      }}>
        <ProbeJobs />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  const open = () => user.click(screen.getByRole('button', { name: /查看 Kicker 与 lmfpd/ }))
  return { user, open, requests, client, launch, respond: (next: unknown) => { reply = next } }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  localStorage.clear()
})

const statusRead = { url: '/api/v1/local', method: 'POST', data: { action: 'probes' } }

it('reads only the local projection on demand and separates plugin availability from authorization', async () => {
  const { open, user, requests, launch } = setup()
  expect(requests).toEqual([])
  await open()
  await screen.findByText('暂无探测记录')
  expect(screen.getAllByText('未授权')).toHaveLength(2)
  expect(screen.getByText('只读插件可用')).toBeTruthy()
  expect(screen.getByText('只读插件已停用')).toBeTruthy()
  expect(screen.getAllByText('下次检查 · 未安排')).toHaveLength(2)
  await user.click(screen.getByText('本机终端操作说明'))
  expect(screen.getByText('agentdrome probes window')).toBeTruthy()
  expect(screen.getByText(/最近 5 分钟的订阅观测/)).toBeTruthy()
  expect(screen.getByText('agentdrome invoke lmfpd.inspect --app codex --input -')).toBeTruthy()
  expect(screen.getByText(/agentdrome probes arm kicker/).textContent).not.toContain('--apply')
  await user.selectOptions(screen.getByLabelText('查看命令示例'), 'lmfpd')
  expect(screen.getByText(/通过 Codex 采样并判读指纹/)).toBeTruthy()
  expect(screen.getByText(/agentdrome probes arm lmfpd/).textContent).toContain('--cost-microusd')
  expect(screen.getByText('agentdrome probes disarm lmfpd --apply')).toBeTruthy()
  expect(screen.getByText('--allow-model-requests')).toBeTruthy()
  expect(requests).toEqual([statusRead])
  expect(launch).not.toHaveBeenCalled()
  expect(localStorage.length).toBe(0)
})

it('shows microdollar precision, UTC limits and reservations left after disarming', async () => {
  const { user, open, requests } = setup(armed)
  await open()
  const kicker = within((await screen.findByText(plan.model)).closest('tr')!)
  expect(kicker.getByText('已授权')).toBeTruthy()
  expect(kicker.getByText('最短间隔 60 秒')).toBeTruthy()
  expect(kicker.getByText('单次预扣 $0.000001')).toBeTruthy()
  expect(kicker.getByText('尝试 1 / 4 次')).toBeTruthy()
  expect(kicker.getByText('预扣 $0.000001 / $1.234567')).toBeTruthy()
  expect(kicker.getByText('下次检查 · ' + time(at + 60))).toBeTruthy()
  const lmfpd = within(screen.getByText('lmfpd · 模型指纹').closest('tr')!)
  expect(lmfpd.getByText('未授权')).toBeTruthy()
  expect(lmfpd.getByText('尝试 2 次')).toBeTruthy()
  expect(lmfpd.getByText('预扣 $0.064')).toBeTruthy()
  expect(lmfpd.getByText('上次尝试 · ' + time(at - 5))).toBeTruthy()
  expect(screen.getByText(/UTC 自然日.*不代表上游账单/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: /查看探测记录/ }))
  expect(screen.getByText('已跳过')).toBeTruthy()
  expect(screen.getByText('当日预算不足')).toBeTruthy()
  const unknown = within(screen.getByText('结果未知').closest('tr')!)
  expect(unknown.getByText('执行中断')).toBeTruthy()
  expect(unknown.getByText('$0.000001')).toBeTruthy()
  expect(screen.getByText('置信度不足')).toBeTruthy()
  expect(screen.getByText('未报告结束时间')).toBeTruthy()
  expect(requests).toEqual([statusRead])
})

it('keeps reports and free-form diagnostics out of the UI, query data and browser storage', async () => {
  const raw = 'fixture-report-not-for-display'
  const { open, user, client } = setup({
    ...armed, report: raw, history: [{ ...event('5', 'unknown', raw), report: raw }],
  })
  await open()
  await user.click(await screen.findByRole('button', { name: /查看探测记录/ }))
  expect(screen.getByText('原因未识别')).toBeTruthy()
  expect(document.body.textContent).not.toContain(raw)
  expect(JSON.stringify(client.getQueryData(['local', home.id, 'probes']))).not.toContain(raw)
  expect(localStorage.length).toBe(0)
})

it('shows a newly authorized lmfpd schedule independently of the disabled reader', async () => {
  const model = 'm'.repeat(160)
  const { open, user, requests } = setup({
    ...empty,
    jobs: [off('kicker'), {
      ...off('lmfpd'), enabled: true, config: { ...plan, kind: 'lmfpd', model },
    }],
    history: [{ ...event('receipt', 'armed'), kind: 'lmfpd' }],
  })
  await open()
  const row = within((await screen.findByText(model)).closest('tr')!)
  expect(row.getByText('只读插件已停用')).toBeTruthy()
  expect(row.getByText('已授权')).toBeTruthy()
  expect(row.getByText('下次检查 · 待首次检查')).toBeTruthy()
  await user.click(screen.getByRole('button', { name: /查看探测记录/ }))
  expect(screen.getAllByText('已授权')).toHaveLength(2)
  await user.click(screen.getByRole('button', { name: /本机模型探测 收起/ }))
  expect(screen.queryByText(model)).toBeNull()
  expect(requests).toEqual([statusRead])
})

it('paginates local history without invoking any task and uses only explicit status refresh', async () => {
  const { open, user, requests, respond } = setup({
    ...armed,
    history: [...Array.from({ length: 15 }, (_, i) => event(String(i), 'skipped', 'no_window')),
      { ...event('last', 'mismatch', 'model_mismatch'), kind: 'lmfpd' }],
  })
  await open()
  await user.click(await screen.findByRole('button', { name: /查看探测记录/ }))
  expect(screen.queryByText('指纹不匹配')).toBeNull()
  await user.click(screen.getByRole('button', { name: '下一页' }))
  expect(screen.getByText('与预期模型不同')).toBeTruthy()
  expect(requests).toEqual([statusRead])
  respond(null)
  await user.click(screen.getByRole('button', { name: '刷新探测状态' }))
  await screen.findByText(/无法核实本机探测状态/)
  expect(screen.queryByText(plan.model)).toBeNull()
  expect(screen.queryByText('未授权')).toBeNull()
  expect(requests).toEqual([statusRead, statusRead])
})

it.each([
  ['legacy', null],
  ['wrong currency', { ...empty, unit: 'usd' }],
  ['unknown time zone', { ...empty, day: 'local' }],
  ['duplicate lane', { ...empty, jobs: [off('kicker'), off('kicker')] }],
  ['missing plan', { ...empty, jobs: [{ ...off('kicker'), enabled: true }, off('lmfpd')] }],
  ['disabled with plan', { ...empty, jobs: [{ ...off('kicker'), config: plan }, off('lmfpd')] }],
  ['invalid model', { ...armed, jobs: [{ ...armed.jobs[0], config: { ...plan, model: 'a..b' } }, off('lmfpd')] }],
  ['wrong owner', { ...armed, jobs: [{ ...armed.jobs[0], config: { ...plan, kind: 'lmfpd' } }, off('lmfpd')] }],
] as const)('does not present %s data as an inactive plan', async (_, payload) => {
  const { open, requests } = setup(payload)
  await open()
  await screen.findByText(/无法核实本机探测状态/)
  expect(screen.queryByText('未授权')).toBeNull()
  expect(screen.queryByText('本机终端操作说明')).toBeNull()
  expect(document.body.textContent).not.toContain('private-failure')
  expect(requests).toEqual([statusRead])
})

it('hides local plans and reads nothing while viewing a remote node', () => {
  const { requests } = setup(armed, true)
  expect(screen.queryByRole('region', { name: '本机模型探测' })).toBeNull()
  expect(requests).toEqual([])
})
