// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Registry } from '../../src/management/plugins/Registry'
import { bindingAction, validService } from '../../src/management/plugins/service-model'
import type { Capability, Inventory, Plugin } from '../../src/management/plugins/model'

afterEach(cleanup)
const host: Host = { id: 'node', name: '远端', online: true, role: 'node', last_seen: 0 }
const target = { app: 'codex', instance: 'default', capability: 'team.read', version: 1 }
const binding = { app: 'codex', instance: 'default', capability: 'team.read', plugin: 'first' }
const capability: Capability = {
  id: 'team.read', version: 1, visibility: 'public', effect: 'read', scope: 'target', bindable: true,
}
const plugin = (id: string, fields: Partial<Plugin> = {}): Plugin => ({
  id, name: id, version: '1', source: 'installed', execution: 'process_v1', status: 'ready', enabled: true,
  builtin: false, permissions: [], requires: [], grants: [], missing_grants: [],
  sha256: 'a'.repeat(64), capabilities: [capability], apps: ['codex'], instances: [], ...fields,
})
const service = {
  ...target, node: host.id, generation: 9, owner: 'first', selected: 'first', via: 'binding', binding,
  state: { plugin: 'first', intent: 'enabled', availability: 'ready', execution: 'running', active: 2, generation: 7 },
  dependencies: { status: 'ready', reason: null, chain: [] }, edges: [], omitted_edges: 0, omitted: 4, error: null,
  candidates: [{ plugin: 'first', reason: 'selected', version: 1 }, { plugin: 'second', reason: 'bound_elsewhere', version: 1 }],
}
const action = (id: string): Action => ({
  id, title: id, allowed: true, version: 1, minimum_host: '0.3.0', scoped: id === 'plugins.bind', local_only: false,
  app_scoped: id === 'plugins.bind_application', permission: id.startsWith('plugins.bind') ? 'plugins.bind' : 'plugins.read',
  risk: 'read', cancel: 'none',
})
const card = (id: string) => within(screen.getByRole('article', { name: '插件 ' + id }))
const select = () => fireEvent.click(card('first').getByRole('button', { name: '查看服务 team.read' }))

function view(options: { plugins?: Plugin[]; scopes?: string[]; result?: Fields; legacy?: boolean } = {}) {
  const data: Inventory = { generation: 9, pending: [], suites: [], bindings: [binding],
    plugins: options.plugins ?? [plugin('first'), plugin('second')] }
  const client = new QueryClient()
  const calls = vi.fn()
  const preview = vi.fn(async () => {})
  const actions = options.legacy ? [] : ['plugins.resolve', 'plugins.doctor', 'plugins.bind', 'plugins.bind_application'].map(action)
  const control: Control = {
    node: host, local: { ...host, id: 'center' }, actions, epoch: 0, scopes: options.scopes, preview, refresh() {},
    request: async () => { throw new Error('Unexpected direct command') },
    allowed: id => actions.some(a => a.id === id),
    query: async <T,>(id: string, input?: Fields) => {
      calls(id, input)
      if (id === 'plugins.resolve') return (options.result || service) as T
      if (id === 'plugins.doctor') return { scripts: { mode: 'service', generation: 9, plugins: [{
        plugin: 'first', state: 'waiting_runtime', generation: 9, attempts: 0, retry_in_ms: null,
        last_error: 'cordis_node_missing', retryable: true, scopes: 0,
      }] } } as T
      throw new Error('Unexpected query')
    },
  }
  render(<QueryClientProvider client={client}><ControlContext.Provider value={control}>
    <Registry data={data} />
  </ControlContext.Provider></QueryClientProvider>)
  fireEvent.click(card('first').getByText('查看能力版本与范围'))
  return { calls, preview }
}

it('shows implementation ownership, intent and type, including a failed but intended registration', () => {
  const { calls } = view({ plugins: [
    plugin('first', { source: 'distribution', execution: 'builtin', previous: { version: '0', sha256: 'abc' } }),
    plugin('second', { builtin: true, source: 'distribution' }),
    plugin('failed', { status: 'failed' }),
    plugin('script', { package: 'mixed', execution: 'cordis' }),
    plugin('member', { package: 'mixed' }),
  ] })
  expect(card('first').getByText(/静态内置/)).toBeTruthy()
  expect(card('first').queryByText('回退插件')).toBeNull()
  expect(card('second').getByText(/随包程序 · 进程 v1/)).toBeTruthy()
  expect(card('failed').getByText(/外部程序.*启用意图 已启用/)).toBeTruthy()
  expect(card('failed').getByText(/登记核验失败/)).toBeTruthy()
  for (const id of ['first', 'second', 'script', 'member']) expect(card(id).queryByText('卸载插件')).toBeNull()
  fireEvent.change(screen.getByLabelText('搜索插件'), { target: { value: 'mixed' } })
  expect(screen.getAllByRole('article')).toHaveLength(2)
  expect(calls).not.toHaveBeenCalled()
})

it('resolves only when selected, keeps activation and registry generations separate and uses the review gate', async () => {
  const { calls, preview } = view()
  expect(calls).not.toHaveBeenCalled()
  select()
  await screen.findByText(/服务第 7 代 · 运行中 · 活动调用 2/)
  expect(screen.getByText(/远端 · Codex \/ default · 登记表第 9 代/)).toBeTruthy()
  expect(screen.getByText(/另有 4 个候选/)).toBeTruthy()
  expect(calls.mock.calls).toEqual([['plugins.resolve', target]])
  expect(preview).not.toHaveBeenCalled()
  fireEvent.click(screen.getByText('预演绑定到 second'))
  expect(preview).toHaveBeenCalledWith('plugins.bind', { ...binding, plugin: 'second' })
  fireEvent.change(screen.getByLabelText('实例标识'), { target: { value: 'other' } })
  expect(screen.queryByLabelText('实际服务状态')).toBeNull()
  expect(calls).toHaveBeenCalledTimes(1)
})

it('distinguishes an available declaration from a Cordis worker awaiting Node', async () => {
  const { calls, preview } = view({ plugins: [plugin('first', { execution: 'cordis', package: 'sample' })] })
  select()
  await screen.findByText(/等待运行时.*缺少 Node.js/)
  expect(calls.mock.calls.map(([id]) => id)).toEqual(['plugins.resolve', 'plugins.doctor'])
  expect(screen.queryByText('预演手动重试')).toBeNull()
  expect(preview).not.toHaveBeenCalled()
})

it('guards target, application and global binding permissions independently', async () => {
  const app = { ...capability, scope: 'application' as const }
  const plugins = ['first', 'second'].map(id => plugin(id, { capabilities: [app] }))
  view({ plugins, scopes: ['plugins.read', 'plugins.bind:codex:default'] })
  select()
  await screen.findByText('当前目标未委托此范围的绑定。')
  expect(screen.queryByText('预演绑定到 second')).toBeNull()
  cleanup()
  const { preview } = view({ plugins, scopes: ['plugins.read', 'plugins.bind:codex'] })
  select()
  fireEvent.click(await screen.findByText('预演绑定到 second'))
  expect(preview).toHaveBeenCalledWith('plugins.bind_application', { ...binding, plugin: 'second' })
  expect(bindingAction({ ...capability, scope: 'global' }, target, 'second')).toEqual({
    action: 'plugins.global_bind', input: { ...binding, app: '', instance: '', plugin: 'second' },
  })
})

it('refuses a stale, malformed or foreign service response, and keeps legacy nodes read-only', async () => {
  for (const change of [{ node: 'other' }, { instance: 'other' }, { state: null }, { binding: null },
    { state: { ...service.state, plugin: 'second' } }, { binding: { ...binding, app: 'agy' } }])
    expect(validService({ ...service, ...change }, host.id, target)).toBe(false)
  view({ result: { ...service, generation: 10 } })
  select()
  await screen.findByText(/登记表已变化/)
  expect(screen.queryByText('预演绑定到 second')).toBeNull()
  cleanup()
  const { calls } = view({ legacy: true })
  select()
  await screen.findByText(/当前目标不提供服务解析/)
  expect(calls).not.toHaveBeenCalled()
})
