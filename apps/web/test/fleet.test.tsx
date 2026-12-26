// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { FleetPanel, useFleet } from '../src/Fleet'
import type { Service } from '../src/FleetService'
import { Nodes } from '../src/Overview'
import { time } from '../src/ui'

const now = 1718000000
const local: Host = { id: 'center', name: 'Center', role: 'hub', online: true, last_seen: now }
const worker: Host = { id: 'worker', name: 'Worker', role: 'node', online: true, last_seen: now }
const at = now - 7200

function Panel() {
  const query = useFleet()
  return <FleetPanel query={query} />
}

function setup(
  mode: 'live' | 'historical' | 'legacy' | 'disconnected' | 'restricted' | 'unknown' | 'single',
  service?: Service | null,
) {
  const user = userEvent.setup()
  const host = { ...worker, online: mode !== 'historical' && mode !== 'disconnected' }
  const nodes = mode === 'single' ? [local] : [local, host]
  const switchTo = vi.fn()
  const launch = vi.fn()
  const calls: string[] = []
  vi.stubGlobal('fetch', async (url: string) => {
    calls.push(url)
    if (url !== '/api/v1/fleet') throw Error('unexpected read')
    return Response.json({
      at: now,
      nodes: [
        {
          node: local,
          mode: 'live',
          observation: {
            at: now, entries: [], partial: false, host_version: '0.2.0',
            service: mode === 'single' ? service : undefined,
          },
        },
        {
          node: mode === 'disconnected' ? worker : host,
          mode: ['historical', 'restricted', 'unknown'].includes(mode) ? mode : 'live',
          observation: { at, entries: [], partial: false, host_version: mode === 'legacy' ? null : '0.1.9', service },
          comparison: {
            total: 2,
            host_match: mode === 'legacy' ? null : false,
            changes: [
              {
                target: 'runtime.status/agy/default',
                hub: { state: 'ready', versions: [2] },
                node: { state: 'disabled', versions: [1] },
              },
              { target: 'report.read/*/*', hub: null, node: { state: 'ready', versions: [1] } },
            ],
          },
        },
      ],
    })
  })
  const dashboard = {
    local,
    nodes,
    api: apiClient('test', vi.fn()),
    switchTo,
    launch,
    actions: [],
    alternatives: [],
    conflicts: [],
    snapshot: { node: local, nodes, plugins: [], bindings: [] },
  }
  const client = new QueryClient({ defaultOptions: { queries: { gcTime: 0, retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={dashboard}>
        {mode === 'single' ? <Nodes /> : <Panel />}
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user, calls, switchTo, launch, client }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('compares host and public interface versions on demand without another request', async () => {
  const { user, calls, launch } = setup('live')
  await screen.findByText('宿主 0.2.0')
  expect(screen.getByText('宿主 0.1.9 · 与中心不同')).toBeTruthy()
  expect(screen.queryByText('runtime.status/agy/default')).toBeNull()
  await user.click(screen.getByRole('button', { name: '公开能力差异 2 项' }))
  const modal = within(screen.getByRole('dialog'))
  expect(modal.getByText('已启用 v2')).toBeTruthy()
  expect(modal.getByText('已停用 v1')).toBeTruthy()
  expect(modal.getByText('未声明')).toBeTruthy()
  expect(calls).toEqual(['/api/v1/fleet'])
  expect(launch).not.toHaveBeenCalled()
})

it.each(['historical', 'disconnected'] as const)(
  'marks %s observations and differences as history and prevents operations',
  async (mode) => {
    const { user, calls, switchTo } = setup(mode)
    await screen.findByText('历史宿主 0.1.9 · 与中心不同')
    const row = within(screen.getByText('Worker').closest('tr')!)
    expect(row.getByText('离线')).toBeTruthy()
    expect(row.getByText(time(at))).toBeTruthy()
    expect(row.getByRole('button', { name: '进入实例' }).hasAttribute('disabled')).toBe(true)
    await user.click(row.getByRole('button', { name: '历史能力差异 2 项' }))
    expect(within(screen.getByRole('dialog')).getByText(/仅历史记录/)).toBeTruthy()
    expect(calls).toHaveLength(1)
    expect(switchTo).not.toHaveBeenCalled()
  },
)

it('does not infer a legacy host version from the center or plugin metadata', async () => {
  setup('legacy')
  await screen.findByText('宿主版本未报告')
  expect(screen.getAllByText('服务信息未报告')).toHaveLength(2)
  expect(screen.queryByText(/与中心不同/)).toBeNull()
  expect(screen.getByRole('button', { name: '公开能力差异 2 项' })).toBeTruthy()
})

const recent: Service['rollouts'][number] = {
  id: 'd327451c-f117-4d19-b611-56539eaa5f9b',
  node_id: worker.id,
  batch: 'canary-2',
  action: 'rollback',
  from_version: '0.2.0',
  to_version: '0.1.1',
  release_sha256: 'e'.repeat(64),
  status: 'rolled_back',
  stage: 'healthy',
  started_at: now - 600,
  finished_at: now - 300,
}

const service: Service = {
  mode: 'serving',
  uptime_seconds: 90060,
  history_status: 'ok',
  rollouts: [
    recent,
    {
      ...recent, id: '5196075e-dad1-48ec-92cb-dbed36202cc7', action: 'switch', batch: 'canary-1',
      status: 'applied', from_version: null, to_version: '0.2.0',
      // Timestamps may go backwards. Preserve the service's sequence.
      started_at: now - 120, finished_at: now - 60, release_sha256: 'b'.repeat(64),
    },
  ],
}

async function workerRow() {
  await screen.findByText('Worker')
  return within(screen.getByText('Worker').closest('tr')!)
}

it('keeps the log scoped to its device, in writer order, with details on demand and no operational calls', async () => {
  const { user, calls, launch, switchTo } = setup('live', service)
  const row = await workerRow()
  expect(row.getByText('常驻服务 · 1 天 1 小时')).toBeTruthy()
  expect(row.getByText('最近版本回退 · 已回退')).toBeTruthy()
  expect(screen.queryByText(recent.release_sha256)).toBeNull()
  await user.click(row.getByRole('button', { name: '升级记录 2' }))
  const modal = within(screen.getByRole('dialog', { name: 'Worker · 升级记录' }))
  expect(modal.getByText(/实时观测/)).toBeTruthy()
  const entries = within(modal.getByRole('list', { name: '分批升级与回退记录' })).getAllByRole('listitem')
  expect(entries).toHaveLength(2)
  expect(within(entries[1]).getByText('版本切换 · 未知版本 → 0.2.0')).toBeTruthy()
  expect(within(entries[1]).getByText('已应用')).toBeTruthy()
  const latest = within(entries[0])
  expect(latest.getByText('版本回退 · 0.2.0 → 0.1.1')).toBeTruthy()
  await user.click(latest.getByText('批次 canary-2'))
  expect(entries[0].querySelector('details')?.open).toBe(true)
  expect(latest.getByText(recent.id)).toBeTruthy()
  expect(latest.getByText(recent.release_sha256)).toBeTruthy()
  await user.click(modal.getByText('在设备本机维护'))
  expect(modal.getByText('agentdrome rollout status')).toBeTruthy()
  expect(modal.queryByRole('button', { name: /更新|执行|回退|备份/ })).toBeNull()
  await user.click(modal.getByRole('button', { name: '关闭窗口' }))
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(calls).toEqual(['/api/v1/fleet'])
  expect(switchTo).not.toHaveBeenCalled()
  expect(launch).not.toHaveBeenCalled()
})

it.each(['historical', 'disconnected'] as const)('treats uptime and unfinished stages as historical when %s', async (mode) => {
  const { user } = setup(mode, {
    ...service,
    rollouts: [{ ...recent, status: 'running', stage: 'restoring', finished_at: null }],
  })
  const row = await workerRow()
  expect(row.getByText('上次为常驻服务 · 1 天 1 小时')).toBeTruthy()
  await user.click(row.getByRole('button', { name: '升级记录 1' }))
  const modal = within(screen.getByRole('dialog'))
  expect(modal.getByText(/仅历史记录/)).toBeTruthy()
  expect(modal.getByText(/无法确认当前服务/)).toBeTruthy()
  expect(modal.getByText('未完成')).toBeTruthy()
  expect(modal.getByText(/等待恢复备份/)).toBeTruthy()
  await user.click(modal.getByText('批次 canary-2'))
  expect(modal.getByText('未记录')).toBeTruthy()
})

it('keeps failed rollout status separate from the currently running host', async () => {
  setup('live', { ...service, rollouts: [{ ...recent, stage: 'starting', status: 'failed' }] })
  const row = await workerRow()
  expect(row.getByText('最近版本回退 · 失败')).toBeTruthy()
  expect(row.getByText('在线')).toBeTruthy()
})

it('marks an open log as historical after a refresh fails while the device still appears online', async () => {
  const { user, client } = setup('live', service)
  const row = await workerRow()
  await user.click(row.getByRole('button', { name: '升级记录 2' }))
  vi.stubGlobal('fetch', async () => Response.json({ error: { code: 'unavailable' } }, { status: 503 }))
  await client.refetchQueries({ queryKey: ['fleet', local.id] })
  const modal = within(screen.getByRole('dialog'))
  await modal.findByText(/无法确认当前服务/)
  expect(modal.queryByText(/实时观测/)).toBeNull()
  await user.keyboard('{Escape}')
  expect(row.getByRole('button', { name: '进入实例' }).hasAttribute('disabled')).toBe(true)
})

it.each(['unavailable', 'wrong-node'] as const)('distinguishes %s history from an empty log', async (mode) => {
  const { user } = setup('live', mode === 'unavailable'
    ? { ...service, history_status: 'unavailable', rollouts: [] }
    : { ...service, rollouts: [{ ...recent, node_id: local.id }] })
  const row = await workerRow()
  expect(row.getByText('升级记录不可用')).toBeTruthy()
  await user.click(row.getByRole('button', { name: '升级记录' }))
  expect(screen.getByText(/无法读取此设备/)).toBeTruthy()
  expect(screen.queryByText('暂无升级记录')).toBeNull()
  expect(screen.queryByText(/canary-/)).toBeNull()
})

it.each(['unknown', 'restricted'] as const)('does not display a stale service for %s devices', async (mode) => {
  setup(mode, service)
  const row = await workerRow()
  expect(row.getByText(mode === 'unknown' ? '暂无观测' : '仅连接状态')).toBeTruthy()
  expect(row.queryByText(/常驻服务/)).toBeNull()
  expect(row.queryByRole('button', { name: /升级记录/ })).toBeNull()
  expect(row.getByRole('button', { name: '进入实例' }).hasAttribute('disabled')).toBe(true)
})

it('does not infer service state or empty history for an old host returning null', async () => {
  setup('legacy', null)
  const row = await workerRow()
  expect(row.getByText('服务信息未报告')).toBeTruthy()
  expect(row.queryByRole('button', { name: /升级记录/ })).toBeNull()
})

it('exposes the local log on single-device installations and identifies one-shot process uptime', async () => {
  const { user, calls } = setup('single', { ...service, mode: 'one_shot', uptime_seconds: 0, rollouts: [] })
  await screen.findByText('单次命令 · 0 秒')
  await user.click(screen.getByRole('button', { name: '升级记录 0' }))
  expect(screen.getByText(/常驻服务状态未知/)).toBeTruthy()
  expect(screen.getByText('暂无升级记录')).toBeTruthy()
  expect(calls).toEqual(['/api/v1/fleet'])
})
