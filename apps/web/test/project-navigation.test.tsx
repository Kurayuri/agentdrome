// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Plugin, Snapshot } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'
import { consoleDiscovery } from '../src/native/actions'
import { catalog } from '../src/navigation/catalog'
import Projects from '../src/projects/Projects'

afterEach(cleanup)

function plugin(id: string, apps: string[], capabilities = ['list']): Plugin {
  return {
    builtin: true, enabled: true, status: 'ready',
    manifest: {
      id, apps, name: id, version: '1', protocol: 1, description: '', instances: ['default'],
      requires: [], permissions: [],
      capabilities: capabilities.map(name => ({
        id: id + '.' + name, version: 1, title: name, description: '', resource: '', presentation: '',
        effect: name === 'list' ? 'read' : 'write', visibility: 'local', input_schema: {}, output_schema: {},
      })),
    },
  }
}

function fixture(plugins: Plugin[]) {
  const client = new QueryClient({ defaultOptions: { queries: { gcTime: 0, retry: false } } })
  const launch = vi.fn()
  const invoke = vi.fn<Dashboard['api']['invoke']>(async (_node, action) => ({
    status: 'ok',
    result: { app: action.app, items: [], servers: [], global_revision: 0, profiles: [] },
  }))
  const node = { id: 'test', name: 'Fixture', role: 'standalone' as const, online: true, last_seen: 1 }
  let listed = false
  function view(plugins: Plugin[]) {
    const snapshot: Snapshot = { node, plugins, nodes: [], bindings: [], supports_expected_plugin: true }
    const discovery = consoleDiscovery(snapshot, true)
    listed = catalog(snapshot, discovery.actions, true).pages.some(page => page.id === 'projects')
    const dashboard: Dashboard = {
      local: node, nodes: [node], snapshot, ...discovery, launch, switchTo: vi.fn(),
      api: { ...apiClient('fixture', vi.fn()), invoke },
    }
    return (
      <QueryClientProvider client={client}>
        <Workspace.Provider value={dashboard}><Projects /></Workspace.Provider>
      </QueryClientProvider>
    )
  }
  const mounted = render(view(plugins))
  return {
    launch, invoke, listed: () => listed, update: (next: Plugin[]) => mounted.rerender(view(next)),
    reads: () => invoke.mock.calls.map(([, a]) => [a.app, a.capability.id]),
  }
}

const target = () => screen.getByRole('combobox', { name: '目标应用' }) as HTMLSelectElement
const button = (name: string) => screen.queryByRole('button', { name })

it('opens an AGY-only template list without exposing writes or unsupported targets', async () => {
  const ctx = fixture([plugin('mcp', ['codex'], ['save']), plugin('resources', ['agy'])])
  expect(ctx.listed()).toBe(true)
  expect(target().value).toBe('agy')
  expect(Array.from(target().options, o => o.value)).toEqual(['agy'])
  expect(button('技能与提示词')?.getAttribute('aria-pressed')).toBe('true')
  expect(button('MCP 服务')).toBeNull()
  expect(button('登记服务')).toBeNull()
  expect(button('新建模板')).toBeNull()
  await screen.findByText('还没有模板')
  expect(ctx.reads()).toEqual([['agy', 'resources.list']])
  expect(ctx.launch).not.toHaveBeenCalled()
})

it('selects a readable section on app changes and opens writes only for the selected application', async () => {
  const ctx = fixture([
    plugin('mcp', ['codex'], ['list', 'save']),
    plugin('resources', ['codex', 'agy'], ['list', 'save']),
  ])
  await screen.findByText('还未登记 MCP 服务')
  expect(button('登记服务')).toBeTruthy()
  fireEvent.change(target(), { target: { value: 'agy' } })
  await screen.findByText('还没有模板')
  expect(button('登记服务')).toBeNull()
  expect(ctx.launch).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: '新建模板' }))
  expect(ctx.launch.mock.calls[0][0].action).toMatchObject({
    app: 'agy', plugin: 'resources', capability: { id: 'resources.save' },
  })
  fireEvent.change(target(), { target: { value: 'codex' } })
  await screen.findByText('还没有模板')
  expect(button('技能与提示词')?.getAttribute('aria-pressed')).toBe('true')
  expect(ctx.reads()).toEqual([['codex', 'mcp.list'], ['agy', 'resources.list'], ['codex', 'resources.list']])
})

it('moves away from a lost grant without switching back on recovery or reading a disabled plugin', async () => {
  const codex = plugin('mcp', ['codex'], ['list', 'save'])
  const agy = plugin('projects', ['agy'])
  const ctx = fixture([codex, agy])
  await screen.findByText('还未登记 MCP 服务')
  ctx.update([{ ...codex, missing_grants: ['missing'] }, agy])
  await screen.findByText('还没有保存组合')
  expect(target().value).toBe('agy')
  expect(button('设置全局组合')).toBeNull()
  expect(button('新建工作区')).toBeNull()
  ctx.update([codex, agy])
  expect(target().value).toBe('agy')
  ctx.update([{ ...agy, enabled: false }, plugin('mcp', ['codex'], ['save'])])
  expect(ctx.listed()).toBe(false)
  expect(screen.queryByRole('combobox', { name: '目标应用' })).toBeNull()
  expect(button('登记服务')).toBeNull()
  expect(ctx.reads()).toEqual([['codex', 'mcp.list'], ['agy', 'projects.list']])
  expect(ctx.launch).not.toHaveBeenCalled()
})

it('keeps the selected app on a section change and removes stale writes on a read-only refresh', async () => {
  const servers = plugin('mcp', ['codex', 'agy'])
  const templates = plugin('resources', ['agy'], ['list', 'save'])
  const ctx = fixture([servers, templates])
  await screen.findByText('还未登记 MCP 服务')
  fireEvent.change(target(), { target: { value: 'agy' } })
  await screen.findByText('还未登记 MCP 服务')
  fireEvent.click(screen.getByRole('button', { name: '技能与提示词' }))
  await screen.findByText('还没有模板')
  expect(button('新建模板')).toBeTruthy()
  ctx.update([servers, plugin('resources', ['agy'])])
  expect(button('新建模板')).toBeNull()
  expect(button('技能与提示词')?.getAttribute('aria-pressed')).toBe('true')
  ctx.update([servers])
  await screen.findByText('还未登记 MCP 服务')
  expect(target().value).toBe('agy')
  expect(button('技能与提示词')).toBeNull()
  expect(ctx.launch).not.toHaveBeenCalled()
})
