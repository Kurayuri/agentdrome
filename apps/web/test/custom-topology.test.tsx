// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { discover, type Capability, type Host, type Plugin, type Snapshot } from '../src/contracts'
import { Workspace, useRead, type Dashboard } from '../src/dashboard'
import { TopologyView } from '../src/custom-views/TopologyView'
import { layoutSource, parseLayout, type Layout } from '../src/custom-views/contract'
import { diagram } from '../src/custom-views/diagram'
import { project } from '../src/custom-views/projection'

const start = 1_800_000_000
const layout: Layout = {
  version: 1, direction: 'accounts-first', connections: 'curve', order: 'most-assigned', palette: 'indigo',
}
const home: Host = { id: 'hidden-hub', name: 'hub', role: 'hub', online: true, last_seen: start }
const node: Host = { id: 'hidden-peer', name: 'hidden-host', role: 'node', online: false, last_seen: start }

function metadata() {
  return {
    providers_available: true,
    at: Math.floor(Date.now() / 1000),
    accounts: [{
      account_id: 'hidden-account', name: 'hidden-name', app: 'hidden-app', revision: 2,
      can_grant: true, can_revoke: true,
      providers: [{ id: 'hidden-provider', revision: 3, name: 'hidden-name', model: 'hidden-model' }],
      nodes: [{ id: node.id, status: 'active' }],
    }],
  }
}

function plugin(id: string, capability: string, candidate: boolean): Plugin {
  const cap: Capability = {
    id: capability, title: 'hidden-caption', description: '', version: 1,
    visibility: 'local', effect: 'read', resource: '',
    input_schema: candidate ? {
      type: 'object', properties: {}, ...{ 'x-host-roles': ['hub'], additionalProperties: false },
    } : {},
    output_schema: candidate ? { ...{ 'x-topology-view': { ...layout } }, type: 'object' } : {},
    presentation: candidate ? 'topology' : '',
  }
  return {
    enabled: true, status: 'ready', builtin: !candidate,
    manifest: {
      id, protocol: 1, version: '1.0.0', name: 'hidden-name', description: '',
      apps: [], instances: [], requires: [], permissions: [], capabilities: [cap],
    },
  }
}

function registry(): Snapshot {
  return {
    host_version: '0.2.0', supports_expected_plugin: true, node: { ...home },
    bindings: [], nodes: [{ ...node }],
    plugins: [plugin('fixture', 'topology.layout', true), plugin('accounts', 'account.topology', false)],
  }
}
function context(snapshot: Snapshot) {
  return { local: home, snapshot, ...discover(snapshot, true) }
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(start * 1000)
})
afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

it('accepts only a fixed, complete data template and enumerated options', () => {
  expect(parseLayout(layout)).toEqual(layout)
  for (const item of [
    {}, null, [], Object.create(layout), { ...layout, version: 2 },
    { ...layout, connections: 'url(#external)' }, { ...layout, order: ['name'] },
    { ...layout, palette: 'toString' }, { ...layout, direction: 'any' },
    { ...layout, query: 'account.snapshot' }, { ...layout, html: '<span>' },
    { ...layout, label: 'arbitrary label' }, { ...layout, href: 'https://example.invalid' },
  ]) expect(parseLayout(item)).toBeUndefined()
})

it('only shows a ready local layout with an unambiguous scoped read and no other grants', () => {
  expect(layoutSource(context(registry()))?.layout).toEqual(layout)
  const denied: Array<(s: Snapshot, p: Plugin, c: Capability) => void> = [
    (s) => { s.supports_expected_plugin = false },
    (s) => { delete s.supports_expected_plugin; s.host_version = '0.1.0' },
    (s) => { delete s.host_version },
    (s) => { s.node.id = 'other' },
    (s) => { s.node.online = false },
    (s) => { s.node.role = 'node' },
    (s) => { s.plugins[1].manifest.capabilities[0].visibility = 'public' },
    (s) => { s.plugins[1].missing_grants = ['provider.list'] },
    (s) => { s.plugins.push(plugin('conflict', 'topology.layout', true)) },
    (_, p) => { p.enabled = false },
    (_, p) => { p.status = 'pending' },
    (_, p) => { p.manifest.protocol = 2 },
    (_, p) => { p.manifest.version = 'unknown version' },
    (_, p) => { p.manifest.requires.push('provider.list') },
    (_, p) => { p.manifest.permissions.push('vault') },
    (_, p) => { p.grants = ['extra.read'] },
    (_, p) => { p.manifest.apps.push('any') },
    (_, p) => { p.manifest.capabilities.push(plugin('other', 'other.read', true).manifest.capabilities[0]) },
    (_, __, c) => { c.visibility = 'public' },
    (_, __, c) => { c.effect = 'write' },
    (_, __, c) => { c.input_schema = {} },
    (_, __, c) => { c.input_schema.properties = { files: { type: 'string' } } },
    (_, __, c) => { c.input_schema['x-host-roles'] = ['hub', 'node'] },
    (_, __, c) => { c.output_schema = {} },
    (_, __, c) => { c.presentation = 'dashboard' },
    (_, __, c) => { c.version = 2 },
  ]
  for (const mutate of denied) {
    const snapshot = registry()
    mutate(snapshot, snapshot.plugins[0], snapshot.plugins[0].manifest.capabilities[0])
    expect(layoutSource(context(snapshot)), mutate.toString()).toBeUndefined()
  }
})

it('projects only bounded ordinal relationships and clears inconsistent data', () => {
  const data = metadata()
  const account = data.accounts[0]
  const raw = { ...data, api_key: 'hidden-credential', text: 'hidden-conversation', path: '/hidden-path' }
  const graph = project(raw, [node], Date.now(), Date.now())!.graph
  expect(graph).toEqual({
    accounts: [1], devices: ['offline'], links: [{ account: 0, device: 0, state: 'active' }],
  })
  const malicious = { ...account, name: '<span>hidden-name</span>' }
  const second = { ...account, account_id: 'other', providers: [] }
  expect(project({ ...raw, accounts: [malicious, second] }, [], Date.now(), Date.now())?.graph.devices).toEqual(['unknown'])
  const reject = (candidate: unknown) => expect(project(candidate, [node], Date.now(), Date.now())).toBeUndefined()
  reject({ ...data, providers_available: false })
  reject({ ...data, at: start - 60 })
  reject({ ...data, accounts: [account, account] })
  for (const invalid of [
    { account_id: '<invalid>' }, { providers: [...account.providers, ...account.providers] },
    { revision: 0 }, { nodes: [account.nodes[0], account.nodes[0]] },
    { nodes: [{ id: 'n', status: 'mystery' }] },
    { nodes: [{ id: 'n', status: 'active', expires_at: start - 10 }] },
    { nodes: [{ id: 'n', status: 'expiring', expires_at: null }] },
    { nodes: [{ id: 'n', status: 'expired', expires_at: start + 5 }] },
    { can_grant: 'yes' }, { can_revoke: false },
    { providers: Array.from({ length: 33 }, (_, i) => ({ id: 'p' + i, revision: 1 })) },
    { providers: Array.from({ length: 16 }, (_, i) => ({ id: 'p' + i, revision: 1 })),
      nodes: Array.from({ length: 7 }, (_, i) => ({ id: 'n' + i, status: 'active' })) },
  ]) reject({ ...data, accounts: [{ ...account, ...invalid }] })
})

it('lays out shared devices and branches in either direction without serializing any source label', () => {
  const data = metadata()
  data.accounts.push({
    ...data.accounts[0], account_id: 'hidden-second', providers: [
      { ...data.accounts[0].providers[0], id: 'hidden-other' },
      { ...data.accounts[0].providers[0], id: 'hidden-third' },
    ],
  })
  const graph = project(data, [node], Date.now(), Date.now())!.graph
  expect(graph.devices).toHaveLength(1)
  const normal = diagram(graph, layout)
  const reversed = diagram(graph, { ...layout, direction: 'devices-first', connections: 'step',
    palette: 'teal', order: 'appearance' })
  expect(normal.html).toContain('供应商 03')
  expect(normal.html).not.toContain('设备 02')
  expect(normal.html).not.toContain('hidden')
  expect(normal.html).toContain(' C')
  expect(reversed.html).toContain(' L')
  expect(reversed.html).not.toEqual(normal.html)
  expect(normal.html).toContain("default-src 'none'")
  expect(normal.html).not.toMatch(/<script|<form|<iframe|<a\b|<image|<style|href=|https?:|url\(/iu)
  expect(diagram(graph, layout, undefined, 400).width).toBeLessThanOrEqual(400)
})

const visible = () => document.querySelector('iframe')
function panel() {
  const snapshot = registry()
  const read = vi.fn()
  let data: unknown = metadata()
  function ui(snapshotUpdatedAt = Date.now(), updated = Date.now()) {
    const value = {
      ...context(snapshot), nodes: snapshot.nodes, snapshotUpdatedAt, api: { read }, launch: vi.fn(), switchTo: vi.fn(),
    } as unknown as Dashboard
    return <Workspace.Provider value={value}><TopologyView data={data} updated={updated} /></Workspace.Provider>
  }
  const result = render(ui())
  function update(next: unknown = metadata(), snapshotUpdatedAt = Date.now(), updated = Date.now()) {
    data = next
    result.rerender(ui(snapshotUpdatedAt, updated))
  }
  function review() {
    fireEvent.click(screen.getByRole('button', { name: '设备关系图' }))
    expect(visible()).toBeNull()
  }
  function allow() {
    review()
    fireEvent.click(screen.getByRole('button', { name: '允许本次查看' }))
    expect(visible()).toBeTruthy()
  }
  return { snapshot, read, update, review, allow }
}

it('renders nothing before approval and releases the frame on close, offline or page exit', () => {
  const { read, review, allow } = panel()
  review()
  fireEvent.click(screen.getByRole('button', { name: '取消' }))
  expect(visible()).toBeNull()
  allow()
  expect(visible()?.getAttribute('sandbox')).toBe('')
  expect(visible()?.getAttribute('referrerpolicy')).toBe('no-referrer')
  expect(visible()?.getAttribute('srcdoc')).not.toContain('hidden')
  fireEvent.click(screen.getByRole('button', { name: '撤销查看并关闭' }))
  expect(visible()).toBeNull()
  allow()
  fireEvent(window, new Event('offline'))
  expect(visible()).toBeNull()
  const launcher = screen.getByRole('button', { name: '设备关系图' }) as HTMLButtonElement
  expect(launcher.disabled).toBe(true)
  fireEvent.click(launcher)
  expect(screen.queryByRole('button', { name: '允许本次查看' })).toBeNull()
  fireEvent(window, new Event('online'))
  expect(visible()).toBeNull()
  allow()
  fireEvent(window, new Event('pagehide'))
  expect(visible()).toBeNull()
  expect(read).not.toHaveBeenCalled()
})

it('requires fresh consent even if a hidden tab becomes visible before a refresh', () => {
  const { allow, update } = panel()
  allow()
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
  try {
    fireEvent(document, new Event('visibilitychange'))
    expect(visible()).toBeNull()
  } finally {
    hidden.mockRestore()
  }
  fireEvent(document, new Event('visibilitychange'))
  update()
  expect(visible()).toBeNull()
})

it('never restores an old approval after a plugin, binding, target or underlying identity change', () => {
  const { snapshot, update, allow } = panel()
  const candidate = snapshot.plugins[0]
  for (const mutation of [
    () => { candidate.manifest.version = '1.1.0' },
    () => { snapshot.host_version = '0.2.1' },
    () => { snapshot.plugins[1].grants = ['provider.list'] },
    () => { Object.assign(candidate.manifest.capabilities[0].output_schema, {
      'x-topology-view': { ...layout, order: 'appearance' },
    }) },
    () => { snapshot.plugins[1].manifest.version = '1.1.0' },
    () => { snapshot.nodes[0].online = true },
    () => { snapshot.bindings.push({ capability: 'topology.layout', app: '', instance: '', plugin: 'fixture' }) },
    () => { candidate.enabled = false },
  ]) {
    allow()
    mutation()
    update()
    expect(visible()).toBeNull()
  }
  candidate.enabled = true
  update()
  expect(visible()).toBeNull()
  for (const mutate of [
    (row: ReturnType<typeof metadata>['accounts'][number]) => { row.account_id = 'different-account' },
    (row: ReturnType<typeof metadata>['accounts'][number]) => { row.revision++ },
    (row: ReturnType<typeof metadata>['accounts'][number]) => { row.providers[0].revision++ },
    (row: ReturnType<typeof metadata>['accounts'][number]) => { row.nodes = [] },
  ]) {
    allow()
    const changed = metadata()
    mutate(changed.accounts[0])
    update(changed)
    expect(visible()).toBeNull()
    update()
    expect(visible()).toBeNull()
  }
  allow()
  snapshot.node.id = 'different-target'
  update()
  expect(visible()).toBeNull()
})

it('ends consent when the required provider catalog changes or disappears', () => {
  const { snapshot, update, allow } = panel()
  const directory = plugin('directory', 'provider.list', false)
  directory.manifest.capabilities[0].visibility = 'public'
  snapshot.plugins[1].manifest.requires.push('provider.list')
  update()
  expect(screen.queryByRole('button', { name: '设备关系图' })).toBeNull()
  snapshot.plugins.push(directory)
  update()
  for (const change of [
    () => { directory.manifest.version = '1.0.1' },
    () => { directory.grants = ['account.list'] },
    () => { directory.enabled = false },
  ]) {
    allow()
    change()
    update()
    expect(visible()).toBeNull()
  }
  expect(screen.queryByRole('button', { name: '设备关系图' })).toBeNull()
  directory.enabled = true
  update()
  expect(visible()).toBeNull()
  allow()
})

it('waits for a new account topology response after changing the directory binding or version', async () => {
  const snapshot = registry()
  const directory = plugin('directory', 'provider.list', false)
  snapshot.plugins.push(directory)
  snapshot.plugins[1].manifest.requires.push('provider.list')
  const client = new QueryClient({ defaultOptions: { queries: { staleTime: 60_000, retry: false } } })
  const read = vi.fn(async () => metadata())
  function Panel() {
    const query = useRead('account.topology')
    return <TopologyView data={query.data} updated={query.dataUpdatedAt} />
  }
  function ui() {
    const value = {
      ...context(snapshot), nodes: snapshot.nodes, snapshotUpdatedAt: Date.now(), api: { read },
    } as unknown as Dashboard
    return <QueryClientProvider client={client}>
      <Workspace.Provider value={value}><Panel /></Workspace.Provider>
    </QueryClientProvider>
  }
  const result = render(ui())
  await act(() => vi.advanceTimersByTimeAsync(5_000))
  for (const change of [
    () => { directory.manifest.version = '1.0.1' },
    () => { snapshot.bindings.push({ capability: 'provider.list', plugin: 'directory', app: '', instance: '' }) },
    () => { snapshot.plugins[1].manifest.version = '1.0.2' },
  ]) {
    fireEvent.click(screen.getByRole('button', { name: '设备关系图' }))
    fireEvent.click(screen.getByRole('button', { name: '允许本次查看' }))
    expect(visible()).toBeTruthy()
    change()
    result.rerender(ui())
    expect(visible()).toBeNull()
    expect(screen.queryByRole('button', { name: '设备关系图' })).toBeNull()
    await act(() => vi.advanceTimersByTimeAsync(5_000))
    expect(screen.queryByRole('button', { name: '设备关系图' })).toBeTruthy()
    expect(visible()).toBeNull()
  }
  expect(read).toHaveBeenCalledTimes(4)
  result.unmount()
  client.clear()
})

it.each(['review', 'view'])('does not bridge a stalled timer during %s with fresh snapshots', (stage) => {
  const { review, allow, update } = panel()
  if (stage === 'review') review()
  else allow()
  // Simulate resumption with network responses ready before throttled timers.
  vi.setSystemTime(Date.now() + 60_000)
  update()
  expect(visible()).toBeNull()
  expect(screen.queryByRole('button', { name: '允许本次查看' })).toBeNull()
  allow()
})

it.each(['snapshot', 'assignment'])('closes when only the %s query stops refreshing', (stalled) => {
  const { update, allow } = panel()
  const old = Date.now()
  const data = metadata()
  allow()
  act(() => vi.advanceTimersByTime(30_000))
  if (stalled === 'snapshot') update(metadata(), old)
  else update(data, Date.now(), old)
  expect(visible()).toBeTruthy()
  act(() => vi.advanceTimersByTime(15_000))
  expect(visible()).toBeNull()
  expect((screen.getByRole('button', { name: '设备关系图' }) as HTMLButtonElement).disabled).toBe(true)
  update()
  expect(visible()).toBeNull()
  allow()
})

it('expires the invitation even if the dialog has never been opened', () => {
  const { update } = panel()
  act(() => vi.advanceTimersByTime(45_000))
  const launcher = screen.getByRole('button', { name: '设备关系图' }) as HTMLButtonElement
  expect(launcher.disabled).toBe(true)
  update()
  expect(launcher.disabled).toBe(false)
  expect(project(metadata(), [node], Date.now(), undefined)).toBeUndefined()
})

it('times out without fresh data, at a status transition or after five minutes even across refreshes', () => {
  const { update, allow } = panel()
  allow()
  act(() => vi.advanceTimersByTime(45_000))
  expect(visible()).toBeNull()
  const data = metadata()
  Object.assign(data.accounts[0].nodes[0], { status: 'expiring', expires_at: data.at + 5 })
  update(data)
  allow()
  act(() => vi.advanceTimersByTime(5_000))
  expect(visible()).toBeNull()
  update()
  allow()
  for (let i = 0; i < 9; i++) {
    act(() => vi.advanceTimersByTime(30_000))
    update()
    expect(visible()).toBeTruthy()
  }
  act(() => vi.advanceTimersByTime(30_000))
  expect(visible()).toBeNull()
})
