import { describe, expect, it } from 'vitest'
import type { Capability, Plugin, Snapshot } from '../src/contracts'
import { consoleDiscovery } from '../src/native/actions'
import { catalog } from '../src/navigation/catalog'
import { emptyLayout, fold, layoutKey, move, parseLayout, remove, rename, reorder, sections, toggle } from '../src/navigation/layout'

const cap: Capability = {
  id: 'sample.info', title: '信息', description: '', version: 1, effect: 'read',
  visibility: 'local', resource: '', input_schema: {}, output_schema: {}, presentation: '',
}
const entry = { version: 1, id: 'show', label: '简介', group: 'data', icon: 'chart', order: 9, capabilities: ['sample.info'] }
function plugin(id = 'sample', navigation: unknown = [entry]): Plugin {
  return {
    enabled: true, status: 'ready', builtin: false,
    manifest: { name: 'Test', protocol: 1, version: '1', description: '', id, apps: ['one', 'two'],
      instances: ['default'], permissions: [], requires: [], capabilities: [cap], navigation },
  }
}
const snap = (plugins: Plugin[], bindings: Snapshot['bindings'] = []): Snapshot => ({
  node: { name: 'Test', id: 'local', role: 'standalone', online: true, last_seen: 123 },
  nodes: [], plugins, bindings,
})
function menu(s: Snapshot, local = true) {
  return catalog(s, consoleDiscovery(s, local).actions, local)
}
const routes = (s: Snapshot, local = true) => menu(s, local).pages.filter(p => p.contribution)
const sample = snap([plugin()])

describe('navigation recommendations', () => {
  it('only offers workspace tools on a supported local host with an active backend', () => {
    const provider = plugin('mcp', [])
    provider.builtin = true
    provider.manifest.apps = ['codex']
    provider.manifest.capabilities = [{ ...cap, id: 'mcp.list' }]
    const current = { ...snap([provider]), supports_expected_plugin: true }
    const list = (s: Snapshot, local = true) => menu(s, local).pages.filter(p => p.group === 'workspace').map(p => p.id)
    expect(list(current)).toEqual(['projects'])
    expect(list(current, false)).toEqual([])
    expect(list(snap([provider]))).toEqual([])
    expect(list({ ...current, plugins: [{ ...provider, enabled: false }] })).toEqual([])
    expect(list({ ...current, plugins: [{ ...provider, builtin: false }] })).toEqual([])
    expect(list({ ...current, plugins: [{ ...provider, missing_grants: ['example.read'] }] })).toEqual([])
  })
  it('folds a group independently of page visibility and removes stale fold settings on deletion', () => {
    const layout = toggle(rename(emptyLayout(), 'u/example', '临时分组'), 'usage')
    const collapsed = parseLayout(JSON.stringify(fold(layout, 'u/example')))
    expect(collapsed.collapsed).toEqual(['u/example'])
    expect(collapsed.hidden).toEqual(['usage'])
    expect(fold(collapsed, 'u/example').collapsed).toEqual([])
    expect(remove(collapsed, 'u/example', menu(sample)).collapsed).toEqual([])
    expect(parseLayout(JSON.stringify({ ...collapsed, collapsed: [1] }))).toEqual(emptyLayout())
  })
  it('adopts a plugin recommendation without a host route change', () => {
    const result = routes(sample)
    expect(result.map(p => p.id)).toEqual(['p/sample/show'])
    expect(result[0]).toMatchObject({ label: '简介', group: 'data', order: 9, icon: 'chart' })
    expect(result[0].contribution?.actions.map(a => a.app)).toEqual(['one', 'two'])
    expect(result[0].contribution?.native).toBeUndefined()
    const data = sections(menu(sample), emptyLayout()).find(g => g.id === 'data')
    expect(data?.pages.map(p => p.id)).toEqual(['p/sample/show', 'usage', 'analysis'])
  })

  it('keeps valid links from later plugins in a large catalog, regardless of install order', () => {
    const plugins = Array.from({ length: 33 }, (_, i) => {
      const action = { ...cap, id: 'sample.info' + i }
      const owner = plugin('sample' + i, Array.from({ length: 16 }, (_, n) => ({
        ...entry, id: 'item' + n, capabilities: [action.id],
      })))
      owner.manifest.capabilities = [action]
      return owner
    })
    const result = menu(snap(plugins))
    const ids = result.pages.filter(p => p.contribution).map(p => p.id)
    expect(ids).toHaveLength(528)
    expect(ids).toEqual(routes(snap([...plugins].reverse())).map(p => p.id))
    const layout = move(emptyLayout(), sections(result, emptyLayout()), 'p/sample32/item15', 'data', ids[0])
    const reloaded = sections(result, parseLayout(JSON.stringify(layout)))
    expect(reloaded.find(g => g.id === 'data')?.pages[0].id).toBe('p/sample32/item15')
  })

  it('honors grants, binding ownership, visibility, protocol, role and disabled entries', () => {
    expect(routes(sample, false)).toHaveLength(0)
    for (const p of [
      { ...plugin(), enabled: false }, { ...plugin(), missing_grants: ['demo'] },
      ...(['disabled', 'pending', 'failed'] as const).map(status => ({ ...plugin(), status })),
    ]) expect(routes(snap([p]))).toHaveLength(0)
    for (const capability of [
      { ...cap, visibility: 'private' as const }, { ...cap, version: 2 },
      { ...cap, input_schema: { 'x-host-roles': ['hub'] } },
    ]) {
      const p = plugin()
      p.manifest.capabilities = [capability]
      expect(routes(snap([p]))).toHaveLength(0)
    }
    const s = snap([plugin(), plugin('other')])
    expect(routes(s)).toHaveLength(0)
    s.bindings.push({ app: 'one', instance: '', plugin: 'other', capability: cap.id })
    expect(routes(s).map(p => p.id)).toEqual(['p/other/show'])
    expect(routes(s)[0].contribution?.actions).toHaveLength(1)
  })

  it('requires every action on one common target', () => {
    const p = plugin('sample', [{ ...entry, capabilities: [cap.id, 'sample.more'] }])
    const other = plugin('other', [])
    for (const owner of [p, other]) owner.manifest.capabilities = [cap, { ...cap, id: 'sample.more' }]
    const s = snap([p, other], [
      { app: 'one', instance: '', plugin: 'sample', capability: cap.id },
      { app: 'two', instance: '', plugin: 'sample', capability: 'sample.more' },
    ])
    expect(routes(s)).toEqual([])
    s.bindings[1].app = 'one'
    expect(routes(s)[0].contribution?.actions).toHaveLength(2)
  })

  it('opens the simulation shortcut only if that node can show the comparison page', () => {
    const action = { ...cap, id: 'simulation.compare' }
    const owner = plugin('simulation', [{ ...entry, id: 'compare', capabilities: [action.id] }])
    owner.builtin = true
    owner.manifest.apps = ['agy']
    owner.manifest.capabilities = [action]
    const current = { ...snap([owner]), supports_expected_plugin: true }
    expect(routes(current)[0].contribution?.native).toBe('simulation')
    expect(routes(snap([owner]))).toEqual([])
    expect(routes(current, false)).toEqual([])
    owner.manifest.apps = ['unsupported']
    expect(routes(current)).toEqual([])
  })

  it('rejects malformed or inactive destinations without losing public pages', () => {
    for (const patch of [
      { id: '#settings' }, { version: 2 }, { label: 'a\u202eb' }, { icon: 'https://example.invalid' },
      { capabilities: [] }, { capabilities: [cap.id, cap.id] }, { order: -1 },
      { view: 'nonexistent' }, { href: '#audit' }, { group_label: '\r' }, { group: 'p/demo' },
    ]) {
      const s = snap([plugin('sample', [{ ...entry, ...patch }])])
      expect(routes(s)).toHaveLength(0)
      expect(menu(s).pages.some(p => p.id === 'plugins')).toBe(true)
    }
    const s = snap([plugin('proxy', [{ ...entry, id: 'local', group: 'system' }])])
    expect(routes(s)[0].group).toBe('extensions')
    expect(routes(s)[0].contribution?.native).toBeUndefined()
  })

  it('matches the host character policy for plugin page and group labels', () => {
    for (const hidden of ['\u007f', '\u00ad', '\u{e0001}', '\u2028', '\u2029']) {
      for (const field of ['label', 'group_label']) {
        const bad = { ...entry, [field]: 'a' + hidden + 'b' }
        expect(routes(snap([plugin('sample', [bad])]))).toHaveLength(0)
      }
    }
    const good = { ...entry, label: '📊'.repeat(32), group_label: '分析 - 数据' }
    expect(routes(snap([plugin('sample', [good])]))).toHaveLength(1)
    expect(routes(snap([plugin('sample', [{ ...good, label: good.label + '图' }])]))).toHaveLength(0)
  })

  it('does not merge arbitrary plugin groups or let them replace system links', () => {
    const s = snap([plugin('local', [{ ...entry, id: 'settings', group: 'system', group_label: '服务' }])])
    const result = menu(s)
    expect(result.groups).toContainEqual({ id: 'p/local/system', label: '服务' })
    expect(result.pages.filter(p => p.id.endsWith('settings'))).toHaveLength(2)
  })
})

describe('per browser and per node navigation', () => {
  it('keeps newly created groups in place when renamed before or after an earlier sort', () => {
    const items = menu(sample)
    for (const sorted of [false, true]) {
      let layout = emptyLayout()
      if (sorted) layout = reorder(layout, sections(items, layout), 'data', 'home')
      layout = rename(layout, 'u/first', '常用')
      layout = rename(layout, 'u/second', '其他')
      layout = move(layout, sections(items, layout), 'usage', 'u/first')
      layout = move(layout, sections(items, layout), 'accounts', 'u/second')
      const before = sections(items, layout)
      const saved = parseLayout(JSON.stringify(layout))
      const renamed = parseLayout(JSON.stringify(rename(saved, 'u/first', '统计')))
      expect(sections(items, renamed)).toEqual(before.map(g => g.id === 'u/first' ? { ...g, label: '统计' } : g))
      expect(sections(items, saved)).toEqual(before)
    }
  })
  it('restores recommended positions on group deletion without reordering unrelated moves', () => {
    const items = menu(sample)
    let layout = rename(emptyLayout(), 'u/temp', '临时')
    layout = move(layout, sections(items, layout), 'jobs', 'data')
    layout = move(layout, sections(items, layout), 'audit', 'data', 'jobs')
    const before = sections(items, layout).filter(g => g.id !== 'u/temp')
    for (const page of ['analysis', 'p/sample/show']) {
      layout = move(layout, sections(items, layout), page, 'u/temp')
    }
    const restored = parseLayout(JSON.stringify(remove(layout, 'u/temp', items)))
    expect(sections(items, restored)).toEqual(before)
  })
  it('persists moves, visibility and order through plugin disable and reinstall', () => {
    const items = menu(sample)
    const id = 'p/sample/show'
    let layout = rename(emptyLayout(), 'u/new', '常用')
    layout = move(layout, sections(items, layout), 'usage', 'u/new')
    layout = move(layout, sections(items, layout), id, 'u/new', 'usage')
    layout = reorder(layout, sections(items, layout), 'u/new', 'home')
    layout = parseLayout(JSON.stringify(toggle(layout, id)))
    expect(layout.hidden).toEqual([id])
    expect(sections(menu(snap([])), layout)[0].pages.map(p => p.id)).toEqual(['usage'])
    expect(sections(items, layout)[0].pages.map(p => p.id)).toEqual([id, 'usage'])
    layout = remove(layout, 'u/new', items)
    expect(sections(items, layout)).toEqual(sections(items, emptyLayout()))
    expect(layoutKey('a', 'b')).not.toBe(layoutKey('b', 'a'))
    expect(layoutKey('a', 'b')).not.toBe(layoutKey('a', 'c'))
  })
  it('never drops a public link moved to a missing plugin group', () => {
    const items = menu(snap([plugin('sample', [{ ...entry, group_label: '示例' }])]))
    const layout = move(emptyLayout(), sections(items, emptyLayout()), 'plugins', 'p/sample/data')
    const current = sections(menu(snap([])), layout)
    expect(current.find(g => g.id === 'system')?.pages.map(p => p.id)).toContain('plugins')
  })
  it('preserves a missing destination until that particular link is moved explicitly', () => {
    const items = menu(snap([plugin('sample', [{ ...entry, group_label: '示例' }])]))
    const inactive = menu(snap([]))
    let layout = move(emptyLayout(), sections(items, emptyLayout()), 'usage', 'p/sample/data')
    layout = move(layout, sections(inactive, layout), 'audit', 'data')
    const active = sections(items, parseLayout(JSON.stringify(layout)))
    expect(active.find(g => g.id === 'p/sample/data')?.pages.map(p => p.id)).toContain('usage')
    expect(active.find(g => g.id === 'data')?.pages.map(p => p.id)).toContain('audit')
    layout = move(layout, sections(inactive, layout), 'usage', 'home')
    expect(sections(items, layout).find(g => g.id === 'home')?.pages.map(p => p.id)).toContain('usage')
  })
  it('allows sorting around temporary links in either direction without changing the absent group', () => {
    const items = menu(snap([plugin('sample', [{ ...entry, group_label: '示例' }])]))
    const inactive = menu(snap([]))
    let layout = move(emptyLayout(), sections(items, emptyLayout()), 'usage', 'p/sample/data')
    const ids = (catalog = inactive, group = 'data') =>
      sections(catalog, parseLayout(JSON.stringify(layout))).find(g => g.id === group)?.pages.map(p => p.id)
    expect(ids()).toEqual(['usage', 'analysis'])
    layout = move(layout, sections(inactive, layout), 'analysis', 'data', 'usage')
    expect(ids()).toEqual(['analysis', 'usage'])
    layout = move(layout, sections(inactive, layout), 'analysis', 'data')
    expect(ids()).toEqual(['usage', 'analysis'])
    layout = move(layout, sections(inactive, layout), 'audit', 'data', 'usage')
    expect(ids()).toEqual(['audit', 'usage', 'analysis'])
    expect(ids(items)).toEqual(['audit', 'analysis'])
    expect(ids(items, 'p/sample/data')).toEqual(['p/sample/show', 'usage'])
  })
  it('discards damaged storage, rejects fake routes and keeps the host catalog intact', () => {
    for (const raw of ['null', '{', JSON.stringify({ ...emptyLayout(), version: 2 }),
      JSON.stringify({ ...emptyLayout(), names: [{ id: 'u/test', label: '\t' }] }),
      JSON.stringify({ ...emptyLayout(), hidden: ['settings', 'settings'] }),
      JSON.stringify({ ...emptyLayout(), positions: [{ id: 'javascript:foo', group: 'data' }] })])
      expect(parseLayout(raw)).toEqual(emptyLayout())
    const forged = { ...emptyLayout(), positions: [{ id: 'fake', group: 'data' }] }
    expect(sections(menu(sample), forged)).toEqual(sections(menu(sample), emptyLayout()))
  })
})
