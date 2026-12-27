// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Plugins } from '../../src/management/plugins/Plugins'
import { validLookup, validResolution, type Lookup, type Resolution } from '../../src/management/plugins/resolution'

afterEach(cleanup)
const input = { app: 'codex', instance: 'default', version: 1, capability: 'page.show' }
function snapshot(node: string, target = input): Resolution {
  const root = { ...target, node, plugin: 'summary' }
  const next = { ...root, plugin: 'feed', capability: 'feed.read' }
  return {
    ...target, node, generation: 12, selected: root.plugin, owner: null, via: 'unique', error: null,
    dependencies: { status: 'ready', reason: null, chain: [] },
    candidates: [{ plugin: root.plugin, version: 1, reason: 'selected' }], omitted: 0,
    edges: [{ consumer: root, provider: next, reason: null }], omitted_edges: 0,
  }
}

const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }))
const edit = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } })

function open(get: (node: string, target: Lookup) => unknown) {
  const host = (id: string): Host => ({ id, name: id, role: 'node', online: true, last_seen: 0 })
  const client = new QueryClient()
  const calls = vi.fn(get)
  function view(id: string, access: 'read' | 'denied' | 'legacy' | 'scoped' = 'read') {
    const actions: Action[] = (access === 'legacy' ? ['plugins.list'] : ['plugins.list', 'plugins.resolve']).map(name => ({
      id: name, title: name, permission: 'plugins.read', version: 1, minimum_host: '1', risk: 'read',
      scoped: false, local_only: false, allowed: access !== 'denied', cancel: 'none',
    }))
    const control: Control = {
      node: host(id), local: host('hub'), actions, epoch: 0,
      scopes: access === 'scoped' ? ['plugins.read:codex:default'] : ['plugins.read'],
      allowed: name => actions.some(a => a.id === name && a.allowed),
      request: async () => { throw new Error('No direct requests') },
      query: async <T,>(name: string, params?: Fields) => {
        if (name === 'plugins.list') return { plugins: [], bindings: [], suites: [], pending: [] } as T
        expect(name).toBe('plugins.resolve')
        return await calls(id, params as Lookup) as T
      },
      preview: async () => { throw new Error('No mutations') }, refresh() {},
    }
    return <QueryClientProvider client={client}>
      <ControlContext.Provider value={control}><Plugins /></ControlContext.Provider>
    </QueryClientProvider>
  }
  const { rerender } = render(view('alpha'))
  click('依赖视图')
  return { calls, switchTo(...args: Parameters<typeof view>) { rerender(view(...args)) } }
}

async function submit() {
  await screen.findByLabelText('能力标识')
  edit('能力标识', input.capability)
  click('查询依赖')
}

it('follows providers, consumers and failed mandatory paths without sending a plugin identity', async () => {
  const { calls } = open((node, target) => {
    const result = snapshot(node)
    if (target.capability !== input.capability) return {
      ...result, ...target, selected: 'feed', candidates: [{ plugin: 'feed', version: 1, reason: 'selected' }],
    }
    const { consumer, provider } = result.edges[0]
    result.dependencies = { status: 'waiting', reason: 'cycle', chain: [consumer, provider, consumer] }
    result.edges.push({ consumer: provider, provider: consumer, reason: 'cycle' })
    return result
  })
  await submit()
  expect(await screen.findByText('等待依赖 · 循环依赖')).toBeTruthy()
  const blocked = within(screen.getByRole('region', { name: '阻塞链' }))
  expect(blocked.getAllByRole('listitem').map(row => row.textContent)).toEqual([
    'page.show · v1summary', 'feed.read · v1feed', 'page.show · v1summary',
  ])
  fireEvent.click(blocked.getByRole('button', { name: '查看 feed.read · v1' }))
  expect(await screen.findByText(/选中实现.*feed/)).toBeTruthy()
  expect(screen.queryByText(/循环依赖/)).toBeNull()
  expect(calls.mock.calls).toEqual([['alpha', input], ['alpha', { ...input, capability: 'feed.read' }]])
})

it('submits the literal target, displays candidate rejection and keeps partial reports explicit', async () => {
  const { calls } = open((node, target) => ({
    ...snapshot(node, target), selected: null, via: null, error: { code: 'unavailable', message: 'hidden' },
    candidates: [{ plugin: 'archive', version: 1, reason: 'version_mismatch' }], omitted: 1,
    edges: [], omitted_edges: 2, dependencies: null,
  }))
  await screen.findByLabelText('能力标识')
  edit('能力标识', input.capability)
  edit('能力版本', '2')
  edit('应用标识', '')
  edit('实例标识', 'desk')
  click('查询依赖')
  expect(await screen.findByText('能力版本不匹配')).toBeTruthy()
  expect(screen.getByText('archive · v1')).toBeTruthy()
  expect(screen.getByText('另有 1 个候选未列出。')).toBeTruthy()
  expect(screen.getByText('另有 2 条关系未列出。')).toBeTruthy()
  expect(screen.queryByText('hidden')).toBeNull()
  expect(calls.mock.calls).toEqual([['alpha', { ...input, version: 2, app: '', instance: 'desk' }]])
  edit('能力版本', '0')
  expect(screen.queryByLabelText('依赖解析结果')).toBeNull()
  expect((screen.getByText('查询依赖') as HTMLButtonElement).disabled).toBe(true)
})

it('discards a late reply after a node change and clears the visible report after revocation', async () => {
  let resolve!: (report: Resolution) => void
  const late = new Promise<Resolution>(done => { resolve = done })
  const { calls, switchTo } = open(node => node === 'alpha' ? late : { ...snapshot(node), selected: 'remote' })
  await submit()
  await waitFor(() => expect(calls).toHaveBeenCalledTimes(1))
  switchTo('beta')
  expect((await screen.findByLabelText('能力标识') as HTMLInputElement).value).toBe('')
  await submit()
  expect(await screen.findByText(/选中实现.*remote/)).toBeTruthy()
  await act(async () => resolve(snapshot('alpha')))
  expect(screen.queryByText(/选中实现.*summary/)).toBeNull()
  switchTo('beta', 'denied')
  expect(screen.getByText('当前目标未委托查看插件与套件。')).toBeTruthy()
  expect(screen.queryByLabelText('依赖解析结果')).toBeNull()
  switchTo('beta', 'scoped')
  expect(screen.queryByLabelText('能力标识')).toBeNull()
  switchTo('legacy', 'legacy')
  expect(await screen.findByText(/不支持查询依赖/)).toBeTruthy()
  expect(calls).toHaveBeenCalledTimes(2)
})

it('hides mismatched reports including nested points and invalid versions', async () => {
  const original = snapshot('alpha')
  for (const key of ['node', 'capability', 'app', 'instance', 'version']) {
    expect(validResolution({ ...original, [key]: 'different' }, 'alpha', input)).toBe(false)
  }
  for (const change of [{ capability: 'invalid id' }, { app: '../bad' }, { instance: '' }, { version: 65536 }]) {
    expect(validLookup({ ...input, ...change })).toBe(false)
  }
  original.edges[0].provider.node = 'other'
  open(() => original)
  await submit()
  expect(await screen.findByText(/无法核对目标或依赖报告/)).toBeTruthy()
  expect(screen.queryByText('feed')).toBeNull()
})
