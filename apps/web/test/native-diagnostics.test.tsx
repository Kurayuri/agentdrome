// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Action, Fields, Host } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { NativeDiagnostics } from '../src/NativeDiagnostics'

const local: Host = { id: 'hub', name: 'Studio', role: 'hub', online: true, last_seen: 1 }
function action(
  id: string,
  app: string,
  effect: Action['capability']['effect'] = 'read',
  plugin = 'native',
): Action {
  return {
    plugin,
    app,
    instance: 'default',
    capability: {
      id,
      version: 1,
      title: id,
      description: '',
      resource: '',
      presentation: '',
      visibility: 'local',
      effect,
      output_schema: {},
      input_schema: {},
    },
  }
}

function setup(node = local, alignPlugin = 'native') {
  const user = userEvent.setup()
  const launch = vi.fn()
  const calls: { app: string; capability: string; input: Fields }[] = []
  const actions = [
    action('runtime.diagnostics', 'codex'),
    action('runtime.align', 'codex', 'write', alignPlugin),
    action('runtime.diagnostics', 'agy'),
    action('hub.check', 'agy', 'refresh'),
    action('hub.install', 'agy', 'write'),
    action('hub.verify', 'agy'),
    action('hub.rollback', 'agy', 'write', 'alternate'),
  ]
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const { capability, app, input } = JSON.parse(String(init.body))
    calls.push({ capability, app, input })
    if (capability !== 'runtime.diagnostics') throw Error('unexpected read')
    const result = {
      app,
      instance: 'default',
      status: 'drift',
      daemon_version: '0.177.4',
      config_revision: 'c'.repeat(64),
      runtime_revision: 'e'.repeat(64),
      warnings: ['private-warning', 'selected_install_differs'],
      runtime: {
        state: 'running',
        installed_version: '1.2.3',
        running_version: '1.1.2',
        reported_version: 'private-data',
      },
      storage: {
        files: { unified: { present: true, changed_after_start: true } },
        file_slot: 'unified',
        config_adc: false,
      },
      features: [
        { name: 'auth_elicitation', config: false, daemon: true, status: 'mismatch' },
        { name: 'api_key_model_discovery', config: true, daemon: true, status: 'match' },
        { name: 'code_mode_host', config: false, daemon: null, status: 'mismatch' },
        { name: 'private-flag' },
      ],
    }
    return Response.json({ status: 'ok', result })
  })
  const context = {
    local,
    nodes: [local],
    snapshot: { node, nodes: [node], plugins: [], bindings: [] },
    actions,
    api: apiClient('test', vi.fn()),
    launch,
    conflicts: [],
    alternatives: [],
    switchTo: vi.fn(),
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={context}>
        <NativeDiagnostics app="agy" />
        <NativeDiagnostics app="codex" />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user, calls, launch }
}
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('runs only the default diagnostic on click and never renders unknown CLI output', async () => {
  const { user, calls, launch } = setup()
  expect(calls).toEqual([])
  await user.click(screen.getByText('检查共享配置'))
  const row = (await screen.findByText('auth_elicitation')).closest('tr')!
  expect(within(row).getByText('关')).toBeTruthy()
  expect(within(row).getByText('开')).toBeTruthy()
  expect(within(row).getByText('不同')).toBeTruthy()
  expect(calls).toEqual([{ app: 'codex', capability: 'runtime.diagnostics', input: {} }])
  expect(screen.queryByText(/private/)).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it('passes a single differing key and the observed revisions to the local confirmation dialog', async () => {
  const { user, calls, launch } = setup()
  await user.click(screen.getByText('检查共享配置'))
  await screen.findByText('0.177.4')
  expect(screen.getByText('c'.repeat(12))).toBeTruthy()
  expect(screen.getByText(/共享此 daemon 的全部客户端/)).toBeTruthy()
  expect(screen.getAllByRole('button', { name: /预览对齐/ })).toHaveLength(1)
  await user.click(screen.getByRole('button', { name: '预览对齐 auth_elicitation' }))
  expect(launch).toHaveBeenCalledWith({
    action: action('runtime.align', 'codex', 'write'),
    fixed: true,
    input: { name: 'auth_elicitation', config_revision: 'c'.repeat(64), runtime_revision: 'e'.repeat(64) },
  })
  expect(calls).toHaveLength(1)
})

it('does not offer an alternate plugin for changes to the observed process', async () => {
  const { user } = setup(local, 'alternate')
  await user.click(screen.getByText('检查共享配置'))
  await screen.findByText('0.177.4')
  expect(screen.queryByRole('button', { name: /预览对齐/ })).toBeNull()
})

it('requires the normal action preview for AGY releases and respects the exact plugin selection', async () => {
  const { user, calls, launch } = setup()
  await user.click(screen.getByText('检查 Hub 与文件槽位'))
  await screen.findByText('1.2.3')
  expect(screen.getByText('1.1.2')).toBeTruthy()
  expect(screen.getByText('unified · 文件模式选中')).toBeTruthy()
  expect(screen.queryByText(/private/)).toBeNull()
  expect(screen.queryByText('hub.rollback')).toBeNull()
  await user.click(screen.getByText('hub.install'))
  expect(launch).toHaveBeenCalledWith({
    action: action('hub.install', 'agy', 'write'),
    fixed: true,
    input: {},
  })
  expect(calls).toEqual([{ app: 'agy', capability: 'runtime.diagnostics', input: {} }])
})

it('never presents a local action while browsing a paired node', () => {
  expect(setup({ ...local, id: 'peer', role: 'node' }).calls).toEqual([])
  expect(screen.queryByRole('button')).toBeNull()
})
