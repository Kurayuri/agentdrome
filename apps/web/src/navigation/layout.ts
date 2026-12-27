import { record } from '../contracts'
import { identifier, plainLabel, type Catalog, type Group, type Page } from './catalog'

// Only save deviations from the live catalog. A disabled plugin can never be
// resurrected by a preference. Its position survives absence and later re-enable.
type Position = { id: string; group: string }
export type Layout = {
  version: 1
  order: string[]
  names: Group[]
  hidden: string[]
  collapsed?: string[]
  positions: Position[]
}
export type Section = Group & { pages: Page[] }
export const emptyLayout = (): Layout => ({ version: 1, order: [], names: [], hidden: [], positions: [] })
export const layoutKey = (home: string, node: string) => 'agentdrome.nav.v1.' + JSON.stringify([home, node])
export const custom = (id: string) => id.startsWith('u/')

const pluginId = (s: unknown) =>
  typeof s === 'string' && s.startsWith('p/') && s.split('/').length === 3 && s.split('/').every(identifier)
const pageId = (id: unknown): id is string => identifier(id) || pluginId(id)
const groupId = (id: unknown): id is string =>
  pageId(id) || (typeof id === 'string' && custom(id) && identifier(id.slice(2)))

export function parseLayout(raw: string | null): Layout {
  if (!raw || raw.length > 192_000) return emptyLayout()
  try {
    const data = JSON.parse(raw)
    const list = (v: unknown, validate: (x: unknown) => boolean) =>
      Array.isArray(v) && v.length <= 512 && v.every(validate) &&
        new Set(v.map(item => record(item) ? item.id : item)).size === v.length
    if (record(data) && data.version === 1 && list(data.order, groupId) &&
      list(data.names, item => record(item) && groupId(item.id) && plainLabel(item.label)) &&
      list(data.hidden, pageId) && (data.collapsed === undefined || list(data.collapsed, groupId)) &&
      list(data.positions, item => record(item) && pageId(item.id) && groupId(item.group))) return data as Layout
  } catch { /* discard an unreadable layout, never the login */ }
  return emptyLayout()
}

// A move into a plugin-owned group must not hide unrelated pages when that plugin disappears.
export function sections(catalog: Catalog, layout: Layout): Section[] {
  const names = new Map(layout.names.map(g => [g.id, g.label]))
  const groups = [...catalog.groups, ...layout.names.filter(g => custom(g.id))]
  const byId = new Map(groups.map(({ id, label }) => [id, {
    id, label: names.get(id) ?? label, pages: [] as Page[],
  }]))
  const pages = new Map(catalog.pages.map(p => [p.id, p]))
  for (const { id, group } of layout.positions) {
    const page = pages.get(id)
    const destination = byId.get(group)
    if (page && destination) {
      destination.pages.push(page)
      pages.delete(id)
    }
  }
  for (const page of pages.values()) byId.get(page.group)?.pages.push(page)
  return [...new Set([...layout.order, ...byId.keys()])].flatMap(id => byId.get(id) ?? [])
}

function insert<T>(items: T[], value: T, before?: T) {
  const index = before === undefined ? -1 : items.indexOf(before)
  if (index < 0) return [...items, value]
  return [...items.slice(0, index), value, ...items.slice(index)]
}

export function reorder(layout: Layout, groups: Section[], id: string, before?: string): Layout {
  if (id === before || !groups.some(g => g.id === id)) return layout
  const all = [...new Set([...layout.order, ...groups.map(g => g.id)])]
  return { ...layout, order: insert(all.filter(other => other !== id), id, before) }
}

export function move(layout: Layout, groups: Section[], id: string, group: string, before?: string): Layout {
  const target = groups.find(g => g.id === group)
  if (id === before || !target || !groups.some(g => g.pages.some(p => p.id === id))) return layout
  // Pages belonging to an absent group are shown in their default group for
  // now. Moving a different page must not overwrite that saved destination.
  const active = new Set(groups.map(g => g.id))
  const temporary = new Set(layout.positions.filter(p => !active.has(p.group)).map(p => p.id))
  // Record only the destination's order, retaining placeholders for inactive plugins.
  const ids = [...new Set([
    ...layout.positions.filter(item => item.group === group).map(p => p.id),
    ...target.pages.map(p => p.id).filter(key => !temporary.has(key)),
  ])].filter(key => key !== id)
  const order = insert(ids, id, before)
  return { ...layout, positions: [
    ...layout.positions.filter(p => !order.includes(p.id)),
    ...order.map(id => ({ id, group })),
  ] }
}

export function rename(layout: Layout, id: string, label: string) {
  return { ...layout, names: [...layout.names.filter(g => g.id !== id), { id, label }] }
}

export function remove(layout: Layout, id: string) {
  if (!custom(id)) return layout
  return { ...layout, order: layout.order.filter(k => k !== id), names: layout.names.filter(g => g.id !== id),
    collapsed: layout.collapsed?.filter(k => k !== id),
    positions: layout.positions.filter(p => p.group !== id) }
}

export function fold(layout: Layout, id: string): Layout {
  const collapsed = layout.collapsed ?? []
  return { ...layout, collapsed: collapsed.includes(id) ? collapsed.filter(k => k !== id) : [...collapsed, id] }
}

export function toggle(layout: Layout, id: string) {
  const hidden = layout.hidden.includes(id) ? layout.hidden.filter(k => k !== id) : [...layout.hidden, id]
  return { ...layout, hidden }
}
