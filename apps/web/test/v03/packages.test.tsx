// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Plugins } from '../../src/management/plugins/Plugins'
import { validPlan } from '../../src/management/plugins/packages-model'
import { Review, type Draft } from '../../src/management/review'

afterEach(cleanup)
const d = 'a'.repeat(64)
const transport = 'b'.repeat(64)
const member = {
  entry: 'script/hello.mjs', runtime: 'cordis',
  manifest: {
    id: 'helper', name: '示例组件', version: '1.0.0', apps: [], instances: [],
    requires: ['summary.read'], permissions: ['local-data'],
    capabilities: [{ id: 'help.show', version: 1, effect: 'read', visibility: 'public', inject: ['summary.read'] }],
  },
}
const next = {
  sha256: d, manifest: {
    format: 1, id: 'demo', version: '1.0.0', minimum_host: '0.3.0', components: [member],
    resources: [{ path: member.entry, sha256: d }],
    navigation: [{ title: '帮助入口', plugin: 'helper', capability: 'help.show', queries: [] }],
  },
}
const report = {
  id: 'demo', action: 'install', generation: 5, node: 'a', ready: true, data_retained: true,
  current: null, next, changes_bindings: false, current_verified: false, sha256: d, size: 135, drain: [],
  components: [{ id: 'helper', action: 'add', enabled: false, next_enabled: false, current_grants: [],
    next_grants: [], bindings: [], permissions: { added: ['local-data'], removed: [] },
    requires: { added: ['summary.read'], removed: [] } }],
}
const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }))
const host = (id: string): Host => ({ id, role: 'node', name: id, online: true, last_seen: 0 })
const action = (id: string): Action => ({
  id, title: id, allowed: true, version: 1, minimum_host: '0.3.0', permission: 'plugins.read',
  risk: 'read', scoped: false, local_only: false, cancel: 'none',
})

function view(access: 'legacy' | 'view' | 'manage' = 'manage') {
  const client = new QueryClient()
  const calls = vi.fn()
  const preview = vi.fn(async () => {})
  const actions = ['plugins.list', 'plugins.discover',
    ...(access === 'legacy' ? [] : ['plugins.packages', 'plugins.package_info']),
    ...(access === 'manage' ? ['plugins.package_install', 'plugins.package_upload'] : [])].map(action)
  function setup(id: string) {
    const control: Control = {
      node: host(id), local: host('center'), actions, epoch: 0, preview,
      allowed: name => actions.some(item => item.id === name),
      request: async () => { throw new Error('unexpected direct request') }, refresh() {},
      query: async <T,>(name: string, input?: Fields) => {
        calls(id, name, input)
        if (name === 'plugins.list') return { plugins: [], bindings: [], suites: [], pending: [{
          id: 'u', source: { kind: 'package' }, sha256: transport, size: 10, offset: 10, complete: true,
        }] } as T
        if (name === 'plugins.packages') return { packages: [], staged: [{ id: 'example' }] } as T
        if (name === 'plugins.package_info') return report as T
        throw new Error('Unexpected query')
      },
    }
    return <QueryClientProvider client={client}>
      <ControlContext.Provider value={control}><Plugins /></ControlContext.Provider>
    </QueryClientProvider>
  }
  const { rerender } = render(setup('a'))
  click('目录包')
  return { calls, preview, change: () => rerender(setup('b')) }
}

it('checks the staged ID, component details and independent digest before a new preview', async () => {
  const { calls, preview, change } = view()
  const staged = await screen.findByRole('article', { name: '预置目录 example' })
  fireEvent.click(staged.querySelector('button')!)
  await screen.findByText('新增权限 local-data')
  expect(calls).toHaveBeenCalledWith('a', 'plugins.package_info', { kind: 'staged', id: 'example' })
  expect(screen.getByText(/帮助入口/)).toBeTruthy()
  expect(screen.getByText(/必需依赖 summary.read/)).toBeTruthy()
  click('预演整包安装')
  expect(preview).toHaveBeenCalledWith('plugins.package_install', { id: 'example', kind: 'staged', digest: d }, expect.any(Function))
  change()
  expect(screen.queryByText('新增权限 local-data')).toBeNull()
  const other = await screen.findByRole('article', { name: '预置目录 example' })
  fireEvent.click(other.querySelector('button')!)
  await screen.findByText(/已阻止安装/)
  expect(screen.queryByRole('button', { name: '预演整包安装' })).toBeNull()
})

it('keeps directory uploads out of the single-file discovery flow', async () => {
  const { calls, preview } = view()
  const upload = await screen.findByRole('article', { name: '暂存目录包 ' + transport })
  fireEvent.click(upload.querySelector('button')!)
  await screen.findByText('新增权限 local-data')
  expect(calls).toHaveBeenCalledWith('a', 'plugins.package_info', { kind: 'upload', id: 'u', sha256: transport })
  click('预演整包安装')
  expect(preview).toHaveBeenCalledWith('plugins.package_install',
    { kind: 'upload', id: 'u', sha256: transport, digest: d }, expect.any(Function))
  click('安装与更新')
  expect(screen.queryByRole('button', { name: '核对并信任程序' })).toBeNull()
  expect(screen.queryByText(transport, { exact: false })).toBeNull()
})

it('does not query a legacy node or expose a write action to a read-only delegate', async () => {
  const { calls } = view('legacy')
  await screen.findByText(/目标未提供目录包管理/)
  expect(calls.mock.calls.every(([, id]) => id === 'plugins.list')).toBe(true)
  cleanup()
  view('view')
  const staged = await screen.findByRole('article', { name: '预置目录 example' })
  fireEvent.click(staged.querySelector('button')!)
  await screen.findByText(/尚未委托安装/)
  expect(screen.queryByLabelText('选择插件目录')).toBeNull()
  expect(screen.queryByRole('button', { name: '预演整包安装' })).toBeNull()
})

it('blocks partial and cross-action plans in the shared confirmation dialog', async () => {
  expect(validPlan(report, 'a', 'plugins.package_install')).toBe(true)
  for (const change of [{ node: 'b' }, { ready: false }, { components: [] }, { sha256: transport },
    { generation: -1 }, { size: 0 }, { next: { ...next, manifest: { ...next.manifest, resources: [] } } },
    { next: { ...next, manifest: { ...next.manifest, components: [member, member] } } }])
    expect(validPlan({ ...report, ...change }, 'a')).toBe(false)
  const draft: Draft = {
    action: action('plugins.package_rollback'), ticket: 'fixture', review: report,
    operation: { id: 'test', node: 'a', state: 'preview', action: 'plugins.package_rollback', scope: { app: '', instance: '' },
      created_at: 0, updated_at: 0, expires_at: Math.ceil(Date.now() / 1000) + 60 },
  }
  const control = { node: host('a'), request: vi.fn() } as unknown as Control
  render(<ControlContext.Provider value={control}><Review draft={draft} close={vi.fn()} /></ControlContext.Provider>)
  await screen.findByText(/目录包预演不完整/)
  await waitFor(() => expect(screen.getByRole('button', { name: '确认执行' }).hasAttribute('disabled')).toBe(true))
  expect(control.request).not.toHaveBeenCalled()
})
