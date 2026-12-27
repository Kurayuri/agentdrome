// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { PluginReport } from '../../src/PluginReport'
import type { Diagnostics, ExecutionCounts, Host, ScriptStatus } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Plugins } from '../../src/management/plugins/Plugins'
import { Review, type Draft } from '../../src/management/review'

afterEach(cleanup)
const sample: ExecutionCounts = {
  plugin: null, runtime: 'cordis', calls: 5, active: 1, succeeded: 1, failed: 3, restarts: 2,
  average_us: 1340, last_error: 'timeout', errors: {
    busy: 0, waiting: 0, revoked: 0, timeout: 2, dropped: 1, cancelled: 0, forbidden: 0,
    invalid: 0, protocol: 0, unavailable: 0, plugin_error: 0, internal: 0,
  },
}
const paused: ScriptStatus = {
  plugin: 'reader', generation: 12, state: 'paused', attempts: 3, retry_in_ms: null,
  last_error: 'cordis_startup_failed', retryable: true, scopes: 0,
}
const snapshot: Diagnostics = {
  checked: 3, issues: [], scripts: { mode: 'service', generation: 12, plugins: [paused] },
  metrics: { runtimes: [sample], plugins: [{ ...sample, plugin: 'reader' }], omitted_calls: 0, omitted_restarts: 0 },
}
const button = (name: string) => screen.getByRole('button', { name })
const retry = '预演手动重试'

it('distinguishes runtime totals, hidden rows and completed latency without echoing free-form errors', async () => {
  const plugins = Array.from({ length: 13 }, (_, i) => ({
    ...sample, plugin: 'reader-' + i, last_error: '/private/plugin/log',
  }))
  render(<PluginReport data={{ ...snapshot, metrics: {
    runtimes: [sample], plugins, omitted_calls: 31, omitted_restarts: 4,
  } }} />)
  const totals = within(await screen.findByRole('article', { name: '运行时 Cordis' }))
  for (const [title, count] of [['调用', '5'], ['成功', '1'], ['失败', '3'], ['重启', '2'],
    ['活动', '1'], ['平均耗时', '1,340 μs']])
    expect(totals.getByText(title).nextElementSibling?.textContent).toBe(count)
  expect(totals.getByText('最近错误 · 超时')).toBeTruthy()
  expect(totals.getByText('超时 2')).toBeTruthy()
  expect(totals.getByText('调用中断 1')).toBeTruthy()
  expect(screen.getByText(/另有 31 次调用、4 次重启/)).toBeTruthy()
  expect(screen.queryByText(/private/)).toBeNull()
  expect(screen.queryByText('reader-12')).toBeNull()
  fireEvent.click(button('下一页'))
  expect(screen.getByText('reader-12')).toBeTruthy()
  fireEvent.change(screen.getByLabelText('按插件标识筛选诊断'), { target: { value: 'READER-3' } })
  expect(screen.getByText('reader-3')).toBeTruthy()
  fireEvent.change(screen.getByLabelText('筛选运行时'), { target: { value: 'builtin' } })
  expect(screen.getByText(/未找到匹配/)).toBeTruthy()
  expect(screen.queryByText(retry)).toBeNull()
})

it('keeps legacy reports readable and blocks malformed worker status', async () => {
  const { rerender } = render(<PluginReport data={{ checked: 1, issues: [] }} />)
  expect(screen.getByText(/未提供运行诊断/)).toBeTruthy()
  rerender(<PluginReport retry={{ enabled: new Set(['reader']), run: vi.fn() }} data={{
    ...snapshot, scripts: { ...snapshot.scripts!, generation: Number.MAX_SAFE_INTEGER + 1 },
  }} />)
  await screen.findByText(/脚本状态不完整/)
  expect(screen.queryByText(retry)).toBeNull()
})

const node: Host = { id: 'target', name: '甲', role: 'node', online: true, last_seen: 0 }
const action = (id: string): Action => ({
  id, title: id, allowed: true, version: 1, minimum_host: '0.3.0', permission: id,
  risk: id === 'plugins.retry' ? 'privileged' : 'read', scoped: false, local_only: false, cancel: 'none',
})

function view(row: Partial<ScriptStatus> = {}, enabled = true, delegated = true) {
  const client = new QueryClient()
  const calls = vi.fn()
  const preview = vi.fn(async () => {})
  const actions = ['plugins.list', 'plugins.doctor', ...(delegated ? ['plugins.retry'] : [])].map(action)
  const control: Control = {
    node, local: { ...node, id: 'hub' }, actions, epoch: 0, preview, refresh() {},
    allowed: name => actions.some(a => a.id === name),
    request: async () => { throw new Error('Unexpected request') },
    query: async <T,>(name: string) => {
      calls(name)
      if (name === 'plugins.list') return { plugins: [{ id: 'reader', execution: 'cordis', enabled }] } as T
      if (name === 'plugins.doctor')
        return { ...snapshot, scripts: { ...snapshot.scripts, plugins: [{ ...paused, ...row }] } } as T
      throw new Error('Unexpected query')
    },
  }
  render(<QueryClientProvider client={client}>
    <ControlContext.Provider value={control}><Plugins /></ControlContext.Provider>
  </QueryClientProvider>)
  fireEvent.click(button('检查插件'))
  return { calls, preview }
}

it('only reads the registry and snapshot before previewing the current generation', async () => {
  const { calls, preview } = view({ state: 'waiting_runtime', last_error: 'cordis_node_missing' })
  await screen.findByText(/缺少 Node.js/)
  expect(calls.mock.calls).toEqual([['plugins.list'], ['plugins.doctor']])
  expect(preview).not.toHaveBeenCalled()
  fireEvent.click(button(retry))
  expect(preview).toHaveBeenCalledWith('plugins.retry', { id: 'reader', generation: 12 })
})

it.each([
  { row: {}, enabled: false }, { row: {}, delegated: false }, { row: { retryable: false } },
  { row: { generation: 11 } }, { row: { state: 'backoff' as const, retry_in_ms: 1275 } },
])('never offers retry to disabled, unapproved, stale and backing-off workers %j', async (item) => {
  const { preview } = view(item.row, 'enabled' in item ? item.enabled : true, 'delegated' in item ? item.delegated : true)
  await screen.findByRole('article', { name: '脚本 reader' })
  if ('retry_in_ms' in item.row) expect(screen.getByText(/1,275 毫秒/)).toBeTruthy()
  expect(screen.queryByText(retry)).toBeNull()
  expect(preview).not.toHaveBeenCalled()
})

it('requires step-up confirmation and refuses a non-retryable preview', async () => {
  const draft: Draft = {
    action: action('plugins.retry'), ticket: 'fixture', review: { id: 'reader', generation: 12, state: 'paused', attempts: 3 },
    operation: { id: 'test', node: node.id, state: 'preview', action: 'plugins.retry', scope: { app: '', instance: '' },
      created_at: 0, updated_at: 0, expires_at: Math.ceil(Date.now() / 1000) + 60 },
  }
  const control = { node, request: vi.fn() } as unknown as Control
  const dialog = (draft: Draft) => <ControlContext.Provider value={control}>
    <Review draft={draft} close={vi.fn()} />
  </ControlContext.Provider>
  const { rerender } = render(dialog(draft))
  await screen.findByText('重新启动脚本 reader')
  expect(button('再次验证')).toBeTruthy()
  expect(button('确认执行').hasAttribute('disabled')).toBe(true)
  rerender(dialog({ ...draft, review: { ...draft.review, state: 'ready' } }))
  expect(screen.getByText(/缺少可重试脚本/)).toBeTruthy()
  expect(button('确认执行').hasAttribute('disabled')).toBe(true)
  expect(control.request).not.toHaveBeenCalled()
})
