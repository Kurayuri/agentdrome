// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import { Workspace, type Dashboard } from '../src/dashboard'
import { Plugins } from '../src/Plugins'
import { type Plugin, type Snapshot, discover } from '../src/contracts'

const local = { id: 'local', online: true, name: 'Home', role: 'standalone', last_seen: 0 } as const
const group = {
  scope: 'target',
  members: ['provider.activate', 'instance.list'],
  target_owners: { codex: 'codex' },
} as const
function plugin(id: string, enabled: boolean): Plugin {
  return {
    builtin: id === 'codex',
    enabled,
    status: enabled ? 'ready' : 'disabled',
    manifest: {
      id,
      name: id,
      version: '1',
      protocol: 1,
      description: '',
      apps: ['codex'],
      instances: ['default'],
      requires: [],
      permissions: [],
      capabilities: [...group.members, 'managed.export', 'managed.restore'].map((id) => ({
        id,
        title: id,
        description: '',
        version: 1,
        effect: id === 'provider.activate' || id === 'managed.restore' ? 'write' : 'read',
        visibility: id.startsWith('managed.') ? 'private' : 'public',
        input_schema: {},
        output_schema: {},
        resource: '',
        presentation: '',
      })),
    },
  }
}

function fixture(switched: boolean, remote = false, configure?: (snapshot: Snapshot) => void) {
  const snapshot: Snapshot = {
    node: remote ? { ...local, id: 'remote' } : local,
    nodes: [],
    groups: [{ ...group, members: [...group.members] }],
    bindings: switched
      ? group.members.map((capability) => ({
          app: 'codex',
          instance: '',
          plugin: 'codex-managed',
          capability,
        }))
      : [],
    plugins: [plugin('codex', true), plugin('codex-managed', switched)],
  }
  configure?.(snapshot)
  const launch = vi.fn()
  const dashboard: Dashboard = {
    local,
    snapshot,
    ...discover(snapshot, !remote),
    launch,
    nodes: [local],
    api: apiClient('test', vi.fn()),
    switchTo: vi.fn(),
  }
  render(
    <QueryClientProvider client={new QueryClient()}>
      <Workspace.Provider value={dashboard}>
        <Plugins />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return launch
}

afterEach(cleanup)

it('offers a local preview with no secrets or automatic migration calls', () => {
  const launch = fixture(false)
  expect(
    screen.getByText('agentdrome plugin replace codex codex-managed --group managed --app codex'),
  ).toBeTruthy()
  expect(screen.queryByText('managed.export')).toBeNull()
  expect(screen.queryByText(/--apply/)).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it('offers the reverse transfer instead of a stale unbind', () => {
  fixture(true)
  expect(
    screen.getByText('agentdrome plugin replace codex-managed codex --group managed --app codex'),
  ).toBeTruthy()
  expect(screen.queryByRole('button', { name: '解绑' })).toBeNull()
})

it('does not offer a local migration command in a remote console', () => {
  fixture(false, true)
  expect(screen.queryByText('受管选择迁移')).toBeNull()
})

it('omits candidates that only cover a subset of the source instances', () => {
  fixture(false, false, (snapshot) => snapshot.plugins[0].manifest.instances.push('extra'))
  expect(screen.queryByText('受管选择迁移')).toBeNull()
})
