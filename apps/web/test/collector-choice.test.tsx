// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import ApplicationMatrix from '../src/ApplicationMatrix'
import { Sync, type Health } from '../src/UsageSync'
import { apiClient } from '../src/api'
import { discover, type Capability, type Host, type Plugin, type Snapshot } from '../src/contracts'
import { useReadEach, Workspace } from '../src/dashboard'

const apps = ['claude', 'gemini', 'opencode', 'pi', 'grokbuild']
const local: Host = { id: 'here', name: 'Test', role: 'standalone', last_seen: 0, online: true }
const usage: Capability = {
  id: 'usage.collect', title: '采集', description: '', version: 1, effect: 'read', visibility: 'public',
  resource: 'usage', presentation: '', input_schema: {}, output_schema: {},
}
function plugin(id: string, apps: string[], status: Plugin['status'] = 'ready'): Plugin {
  return {
    enabled: status !== 'disabled', status, builtin: false,
    manifest: {
      id, apps, name: id, protocol: 1, version: '1', description: '', instances: ['default'],
      requires: [], permissions: [], capabilities: [usage],
    },
  }
}

const sync = plugin('sync', ['claude'])
sync.manifest.capabilities = [
  { ...usage, id: 'telemetry.sync', effect: 'refresh' },
  { ...usage, id: 'telemetry.health' },
]

function Panels() {
  const health = useReadEach<Health>('telemetry.health')
  return <><ApplicationMatrix /><Sync app="" health={health} /></>
}

function mount(plugins: Plugin[], selected?: string, remote = false) {
  const snapshot: Snapshot = {
    node: remote ? { ...local, id: 'peer', role: 'node' } : local,
    nodes: [], plugins,
    bindings: selected ? [{ plugin: selected, app: 'claude', instance: 'default', capability: usage.id }] : [],
  }
  const api = apiClient('test', vi.fn())
  const read = vi.spyOn(api, 'read').mockResolvedValue({
    pending: 0, scheduled: false, quota: false, usage_available: true, quota_available: false,
    usage: { coverage: 'partial', managed_profiles: 0 },
  })
  const launch = vi.fn()
  const workspace = {
    local, snapshot, api, launch, nodes: [], switchTo: vi.fn(), ...discover(snapshot, !remote),
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={workspace}><Panels /></Workspace.Provider>
    </QueryClientProvider>,
  )
  const guide = within(screen.getByRole('region', { name: '应用能力' }))
  const claude = within(guide.getByRole('row', { name: /Claude Code/ }))
  return { guide, claude, read, launch, user: userEvent.setup() }
}

afterEach(cleanup)

it('shows only local instructions for each optional program without installing or scanning', async () => {
  const { guide, user, read, launch } = mount([])
  await user.click(guide.getByText('安装与权限说明'))
  const select = guide.getByLabelText('查看采集器说明')
  for (const id of [...apps.map((app) => 'usage-' + app), 'extra-usage']) {
    await user.selectOptions(select, id)
    expect(guide.getByText('./agentdrome plugin install ./agentdrome-' + id + ' --trust')).toBeTruthy()
    expect(guide.getByText('./agentdrome plugin enable ' + id + ' --apply')).toBeTruthy()
    expect(guide.queryByRole('button', { name: /安装|启用/ })).toBeNull()
  }
  expect(guide.getByText(/获授权的配对中心/)).toBeTruthy()
  expect(guide.queryByText('可采集')).toBeNull()
  expect(read).not.toHaveBeenCalled()
  expect(launch).not.toHaveBeenCalled()
})

it('distinguishes a disabled single app from the active bundle and checks unknown remote state locally', async () => {
  const { guide, user, claude } = mount([plugin('usage-claude', ['claude'], 'disabled'), plugin('extra-usage', apps)], undefined, true)
  expect(claude.getByText('extra-usage')).toBeTruthy()
  await user.click(guide.getByText('安装与权限说明'))
  expect(guide.getByText('usage-claude · 已停用')).toBeTruthy()
  expect(guide.getByText(/该应用当前使用 extra-usage/)).toBeTruthy()
  await user.selectOptions(guide.getByLabelText('查看采集器说明'), 'usage-gemini')
  expect(guide.getByText('usage-gemini · 当前不可见')).toBeTruthy()
  expect(guide.getByText('./agentdrome plugin list')).toBeTruthy()
  expect(guide.queryByText(/plugin install/)).toBeNull()
})

it('requires a choice when the same application has two collectors even if sync still has a queue', async () => {
  const { guide, claude, user, launch } = mount([plugin('usage-claude', ['claude']), plugin('extra-usage', ['claude']), sync])
  expect(claude.getByText('需核对绑定')).toBeTruthy()
  expect(claude.queryByText('可采集')).toBeNull()
  await user.click(guide.getByText('安装与权限说明'))
  expect(guide.getByText(/在“待绑定能力”中/)).toBeTruthy()
  expect(screen.queryByRole('button', { name: '同步 Claude Code' })).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it.each(['usage-claude', 'extra-usage'])('keeps only the selected %s route and its default-directory coverage', async (id) => {
  const { claude, read, user, launch } = mount([plugin('usage-claude', ['claude']), plugin('extra-usage', apps), sync], id)
  expect(claude.getByText(id)).toBeTruthy()
  expect(await screen.findByText('部分默认会话无法核实')).toBeTruthy()
  expect(screen.queryByText(/个受管目录/)).toBeNull()
  expect(read.mock.calls.map(([, action]) => action.capability.id)).toEqual(['telemetry.health'])
  await user.click(screen.getByRole('button', { name: '同步 Claude Code' }))
  expect(launch).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    fixed: true, input: { usage: true, quota: false },
  }))
})
