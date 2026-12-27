// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeAll, expect, it, vi } from 'vitest'
import { apiClient } from '../../src/api'
import type { Fields, Plugin, Snapshot } from '../../src/contracts'
import { Workspace, type Dashboard } from '../../src/dashboard'
import type { Action } from '../../src/management/control'
import { catalog } from '../../src/navigation/catalog'
import { emptyLayout, move, parseLayout, rename, sections, toggle } from '../../src/navigation/layout'
import { Navigation, useNavigation } from '../../src/navigation/Navigation'
import { packagePages } from '../../src/navigation/packages'
import { Route } from '../../src/navigation/Route'

vi.mock('../../src/identity/Identity', () => ({ useIdentity: () => ({ admin: true, verified: true }) }))
// Keep the first Vite transform of the lazy route outside the DOM assertion
// timeout. Route creation and all authorization checks still run per test.
beforeAll(async () => { await import('../../src/navigation/PackageRoute') })
afterEach(() => { cleanup(); location.hash = '' })

const actions = ['plugins.pages', 'plugins.page_read', 'plugins.page', 'plugins.page_write'].map((id): Action =>
  ({ id, version: 1, title: id, permission: id === 'plugins.page_write' ? id : 'plugins.pages',
    minimum_host: '0.3.0', allowed: true, local_only: false, cancel: 'preview', scoped: false,
    risk: id === 'plugins.page_write' ? 'privileged' : 'read' }))
const node = { id: 'node', name: 'Fixture', online: true, role: 'standalone' as const, last_seen: 1 }
const entry = { plugin: 'reader', app: '', instance: 'default', generation: '3', capability: 'brief.help',
  title: '说明', effect: 'read' as const, sha256: null, queries: [] }
const change = { ...entry, capability: 'brief.change', title: '改名', effect: 'write' as const }
const plugin: Plugin = {
  package_id: 'example', enabled: true, builtin: false, status: 'ready',
  manifest: { id: 'reader', version: '1', protocol: 1, apps: [], name: 'Reader', instances: [], description: '',
    requires: [], permissions: [], capabilities: [entry, change].map(target => ({
      id: target.capability, version: 1, effect: target.effect, title: target.title, description: '',
      visibility: 'public', resource: '', presentation: '', input_schema: {}, output_schema: {},
    })) },
}
const snapshot: Snapshot = { node, nodes: [], plugins: [plugin], bindings: [] }
const list = { node: node.id, epoch: '9', entries: [entry, change] }
const path = '#pkg/example/reader/brief.help/_/default'

it('accepts only issued, unambiguous permissions, owners, targets and same-owner public queries', () => {
  const pages = packagePages(snapshot, actions, list)
  expect(pages.map(page => page.label)).toEqual(['说明', '改名'])
  expect('#' + pages[0].id).toBe(path)
  const denied = actions.map(a => ({ ...a, allowed: a.risk === 'read' }))
  expect(packagePages(snapshot, denied, list)).toEqual(pages.slice(0, 1))
  expect(packagePages(snapshot, actions.slice(1), list)).toEqual([])
  expect(packagePages(snapshot, [...actions, actions[0]], list)).toEqual([])
  expect(packagePages(snapshot, actions, { ...list, node: 'other' })).toEqual([])
  expect(packagePages(snapshot, actions, { ...list, entries: [entry, entry] })).toEqual([])
  for (const patch of [{ package_id: undefined }, { enabled: false }, { status: 'disabled' as const }])
    expect(packagePages({ ...snapshot, plugins: [{ ...plugin, ...patch }] }, actions, list)).toEqual([])
  for (const patch of [{ instance: '../' }, { title: 'bad\u202e' }, { generation: 2 }, { plugin: 'unknown' },
    { sha256: 'a'.repeat(64), queries: ['brief.change'] }, { queries: ['brief.help'] }])
    expect(packagePages(snapshot, actions, { ...list, entries: [{ ...entry, ...patch }] })).toEqual([])
})

it('keeps layout hints when a package goes away without manufacturing a missing route', () => {
  const pages = packagePages(snapshot, actions, list)
  const menu = catalog(snapshot, [], true, true, pages)
  const layout = rename(emptyLayout(), 'u/mine', '我的分组')
  const placed = move(layout, sections(menu, layout), pages[0].id, 'u/mine')
  const saved = parseLayout(JSON.stringify(toggle(placed, pages[1].id)))
  expect(saved.hidden).toEqual([pages[1].id])
  for (const managed of [true, false]) {
    const groups = sections(catalog(snapshot, [], true, managed, pages), saved)
    expect(groups.find(g => g.id === 'u/mine')?.pages).toEqual(managed ? [pages[0]] : [])
  }
  expect(sections(catalog(snapshot, [], true, true), saved).flatMap(g => g.pages).some(p => p.id === pages[0].id)).toBe(false)
})

function Shell() {
  const nav = useNavigation()
  return <>
    <Navigation nav={nav} close={vi.fn()} organize={vi.fn()} logout={vi.fn()} />
    <Route page={nav.current} missing={nav.missing} />
  </>
}

function fixture({ update = false, stale = false, suspend = false, admin = true } = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { gcTime: 0, retry: false } } })
  const commands: Fields[] = []
  let permission = true
  let signal: AbortSignal | undefined
  const api = apiClient('', vi.fn())
  api.invoke = vi.fn()
  api.management = async <T,>(body: Fields, abort?: AbortSignal) => {
    const command = body.command as Fields
    commands.push(command)
    const operation = { state: 'preview', node: node.id, action: 'plugins.page_write',
      scope: { app: '', instance: 'default' }, id: 'test', expires_at: Math.floor(Date.now() / 1000) + 60 }
    const send = (data: Fields) => ({ node: node.id, version: 1, ...data } as T)
    if (command.type === 'discover') return send({ actions: permission ? actions : [] })
    if (command.action === 'plugins.pages') return send({ result: list })
    if (command.action === 'plugins.page_read') {
      signal = abort
      if (suspend) return new Promise<T>(() => {})
      return send({ result: { message: '只读结果' } })
    }
    if (command.type === 'preview') return send({ operation, ticket: 'test',
      review: { ...change, generation: stale ? '2' : '3', warning: '请核对', package_id: 'example', version: '1',
        preview: { text: '<b>插件声明</b>' } } })
    if (command.type === 'confirm') return send({ operation: { ...operation, state: 'succeeded' } })
    throw new Error('unexpected command')
  }
  const value: Dashboard = { local: node, snapshot, api, nodes: [], launch: vi.fn(), switchTo: vi.fn(),
    openManagement: admin ? vi.fn() : undefined, actions: [], conflicts: [], alternatives: [] }
  location.hash = update ? path.replace('brief.help', 'brief.change') : path
  const view = (current: Dashboard) =>
    <QueryClientProvider client={client}><Workspace.Provider value={current}><Shell /></Workspace.Provider></QueryClientProvider>
  const { rerender } = render(view(value))
  return {
    value, signal: () => signal, commands,
    replaceRegistry(revision: number) {
      rerender(view({ ...value, snapshot: { ...snapshot, registry_generation: revision } }))
    },
    revoke() { permission = false; return client.invalidateQueries({ queryKey: ['management'] }) },
  }
}

it('never starts discovery or opens a deep link under a legacy login', async () => {
  const { commands } = fixture({ admin: false })
  await screen.findByText('该入口在当前节点不可用')
  expect(commands).toEqual([])
})

it('uses a successful local directory receipt even on a loopback-only device', async () => {
  const online = vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(false)
  try {
    const { commands } = fixture()
    await screen.findByRole('button', { name: '查询' })
    expect(commands.filter(c => c.action === 'plugins.pages')).toHaveLength(1)
    expect(commands.some(c => c.action === 'plugins.page_read')).toBe(false)
  } finally {
    online.mockRestore()
  }
})

it('does not execute an authorized deep link until clicked, and sends only the exact page read target', async () => {
  const { value, commands } = fixture()
  const read = await screen.findByRole('button', { name: '查询' })
  expect(commands.filter(command => command.action === 'plugins.page_read')).toEqual([])
  expect(commands.filter(command => command.type === 'discover')).toHaveLength(1)
  fireEvent.click(read)
  await screen.findByText('只读结果')
  expect(commands.filter(command => command.action === 'plugins.page_read')).toEqual([{
    type: 'query', action: 'plugins.page_read', input: { query: 'brief.help', input: {},
      app: '', instance: 'default', generation: '3', plugin: 'reader', capability: 'brief.help', epoch: '9' },
  }])
  expect(value.launch).not.toHaveBeenCalled()
  expect(value.api.invoke).not.toHaveBeenCalled()
})

it('removes the active target and aborts in-flight reads on delegation loss', async () => {
  const { signal, revoke } = fixture({ suspend: true })
  fireEvent.click(await screen.findByRole('button', { name: '查询' }))
  await waitFor(() => expect(signal()?.aborted).toBe(false))
  await revoke()
  await screen.findByText('该入口在当前节点不可用')
  expect(signal()?.aborted).toBe(true)
})

it.each([true, false])('requires an explicit host confirmation and matching review generation, stale=%s', async stale => {
  const { commands } = fixture({ update: true, stale })
  const start = await screen.findByRole('button', { name: '前往宿主预演' })
  expect(commands.some(c => c.type === 'preview')).toBe(false)
  fireEvent.click(start)
  const confirm = await screen.findByRole('button', { name: '确认执行' })
  expect(commands.filter(c => c.type === 'preview')).toHaveLength(1)
  expect(commands.some(c => c.type === 'confirm')).toBe(false)
  expect(confirm.hasAttribute('disabled')).toBe(stale)
  if (!stale) {
    const report = screen.getByRole('region', { name: '插件报告' })
    expect(report.textContent).toContain('<b>插件声明</b>')
    expect(report.querySelector('b')).toBeNull()
  }
  fireEvent.click(confirm)
  expect(commands.filter(c => c.type === 'confirm')).toHaveLength(stale ? 0 : 1)
})

it('retires stale output through a registry change even if every public manifest stays identical', async () => {
  const { commands, value, replaceRegistry } = fixture()
  fireEvent.click(await screen.findByRole('button', { name: '查询' }))
  await screen.findByText('只读结果')
  const original = value.api.management
  let release!: () => void
  const pending = new Promise<void>(resolve => { release = resolve })
  value.api.management = async <T,>(body: Fields, signal?: AbortSignal) => {
    if ((body.command as Fields).action === 'plugins.pages') await pending
    return original<T>(body, signal)
  }
  replaceRegistry(2)
  try {
    expect(screen.queryByText('只读结果')).toBeNull()
    expect(screen.queryByRole('link', { name: entry.title })).toBeNull()
    expect(screen.queryByRole('button', { name: '查询' })).toBeNull()
  } finally {
    release()
  }
  await screen.findByRole('button', { name: '查询' })
  expect(commands.filter(c => c.action === 'plugins.pages')).toHaveLength(2)
  expect(commands.filter(c => c.action === 'plugins.page_read')).toHaveLength(1)
  expect(screen.queryByText('只读结果')).toBeNull()
})

it('clears a hidden package and requires a fresh directory before any restored content', async () => {
  const { value, commands } = fixture()
  const visibility = vi.spyOn(document, 'hidden', 'get')
  const setHidden = (hidden: boolean) => {
    visibility.mockReturnValue(hidden)
    fireEvent(document, new Event('visibilitychange'))
  }
  try {
    fireEvent.click(await screen.findByRole('button', { name: '查询' }))
    await screen.findByText('只读结果')
    const respond = value.api.management
    let reject!: () => void
    const directory = new Promise<never>((_, fail) => { reject = () => fail(new Error('offline')) })
    let requests = 0
    value.api.management = async <T,>(body: Fields, signal?: AbortSignal) => {
      if ((body.command as Fields).action === 'plugins.pages') {
        requests++
        return directory
      }
      return respond<T>(body, signal)
    }

    setHidden(true)
    expect(screen.queryByText('只读结果')).toBeNull()
    expect(screen.queryByRole('button', { name: '查询' })).toBeNull()
    setHidden(false)
    await waitFor(() => expect(requests).toBe(1))
    expect(screen.queryByText('只读结果')).toBeNull()
    expect(screen.queryByRole('link', { name: entry.title })).toBeNull()
    reject()
    await screen.findByText('该入口在当前节点不可用')
    expect(screen.queryByRole('button', { name: '查询' })).toBeNull()
    value.api.management = respond
    setHidden(true)
    setHidden(false)
    await screen.findByRole('button', { name: '查询' })
    expect(screen.queryByText('只读结果')).toBeNull()
    expect(commands.filter(c => c.action === 'plugins.page_read')).toHaveLength(1)
  } finally {
    visibility.mockRestore()
  }
})
