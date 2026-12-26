// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { FleetPanel, useFleet } from '../src/Fleet'
import { time } from '../src/ui'

const now = 1718000000
const local: Host = { id: 'center', name: 'Center', role: 'hub', online: true, last_seen: now }
const worker: Host = { id: 'worker', name: 'Worker', role: 'node', online: true, last_seen: now }
const at = now - 7200

function Panel() {
  const query = useFleet()
  return <FleetPanel query={query} />
}

function setup(mode: 'live' | 'historical' | 'legacy' | 'disconnected') {
  const user = userEvent.setup()
  const host = { ...worker, online: mode !== 'historical' && mode !== 'disconnected' }
  const nodes = [local, host]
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
          observation: { at: now, entries: [], partial: false, host_version: '0.2.0' },
        },
        {
          node: mode === 'disconnected' ? worker : host,
          mode: mode === 'historical' ? 'historical' : 'live',
          observation: { at, entries: [], partial: false, host_version: mode === 'legacy' ? null : '0.1.9' },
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
        <Panel />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user, calls, switchTo, launch }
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
  expect(screen.queryByText(/与中心不同/)).toBeNull()
  expect(screen.getByRole('button', { name: '公开能力差异 2 项' })).toBeTruthy()
})
