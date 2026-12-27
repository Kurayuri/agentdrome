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
export type TitledSection = Section & { title: string }
export const emptyLayout = (): Layout => ({ version: 1, order: [], names: [], hidden: [], positions: [] })
export const layoutKey = (home: string, node: string) => 'agentdrome.nav.v1.' + JSON.stringify([home, node])
export const custom = (id: string) => id.startsWith('u/')

// A plugin can suggest the same name as another plugin or an existing group.
// Only qualify ambiguous titles. Never persist the qualifier as a user rename.
export function groupTitles(groups: Section[]): TitledSection[] {
  const counts = new Map<string, number>()
  for (const { label } of groups) counts.set(label, (counts.get(label) ?? 0) + 1)
  return groups.map(group => {
    const { id, label } = group
    const source = custom(id) ? '自建' : id.startsWith('p/') ? '插件 ' + id.slice(2) : '宿主'
    return { ...group, title: counts.get(label) === 1 ? label : label + ' · ' + source }
  })
}

const pluginId = (s: unknown) =>
  typeof s === 'string' && s.startsWith('p/') && s.split('/').length === 3 && s.split('/').every(identifier)
const pageId = (id: unknown): id is string => {
  if (identifier(id) || pluginId(id)) return true
  if (typeof id !== 'string' || !id.startsWith('pkg/')) return false
  const parts = id.split('/')
  return parts.length === 6 && parts.every((part, index) => (index === 4 && part === '_') || identifier(part))
}
const groupId = (id: unknown): id is string =>
  identifier(id) || pluginId(id) || (typeof id === 'string' && custom(id) && identifier(id.slice(2)))

export function parseLayout(raw: string | null): Layout {
  if (!raw || raw.length > 1_048_576) return emptyLayout()
  try {
    const data = JSON.parse(raw)
    const list = (v: unknown, validate: (x: unknown) => boolean) =>
      Array.isArray(v) && v.length <= 4096 && v.every(validate) &&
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
    const destination = byId.get(group) ?? (page && byId.get(page.group))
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
  if (before !== undefined && !target.pages.some(p => p.id === before)) return layout
  // Keep a single sequence. Sections project it onto the currently available
  // groups, so a temporary fallback remains a valid drop target without
  // overwriting its preferred group or moving other inactive entries.
  const positions = layout.positions.filter(p => p.id !== id)
  const recorded = new Set(layout.positions.map(p => p.id))
  for (const page of target.pages) {
    if (page.id !== id && !recorded.has(page.id)) positions.push({ id: page.id, group })
  }
  const anchor = before === undefined ? undefined : positions.find(p => p.id === before)
  return { ...layout, positions: insert(positions, { id, group }, anchor) }
}

export function rename(layout: Layout, id: string, label: string) {
  // Newly created groups follow names until the user explicitly sorts them.
  const names = [...layout.names]
  const index = names.findIndex(g => g.id === id)
  names[index < 0 ? names.length : index] = { id, label }
  return { ...layout, names }
}

// Moving a link into a group records its existing links too. Dropping a
// position outright would put a returning link after all those saved links.
// Anchor it to the next recommended neighbour, or the previous one at the end.
// Without a saved neighbour, leave the order entirely to the live catalog.
function restore(positions: Position[], deleted: string, catalog: Catalog) {
  const saved = new Map(positions.map(p => [p.id, p]))
  const pending = new Map<string, Position[]>()
  const before = new Map<Position, Position[]>()
  const last = new Map<string, Position>()
  for (const { id, group } of catalog.pages) {
    const position = saved.get(id)
    if (position?.group === deleted) {
      if (!pending.has(group)) pending.set(group, [])
      pending.get(group)!.push({ id, group })
    } else if (position?.group === group) {
      const links = pending.get(group)
      if (links) before.set(position, links)
      pending.delete(group)
      last.set(group, position)
    }
  }
  return positions.flatMap(position => {
    if (position.group === deleted) return []
    const after = last.get(position.group) === position ? pending.get(position.group) : undefined
    return [...(before.get(position) ?? []), position, ...(after ?? [])]
  })
}

export function remove(layout: Layout, id: string, catalog: Catalog) {
  if (!custom(id)) return layout
  return { ...layout, order: layout.order.filter(k => k !== id), names: layout.names.filter(g => g.id !== id),
    collapsed: layout.collapsed?.filter(k => k !== id),
    positions: restore(layout.positions, id, catalog) }
}

export function fold(layout: Layout, id: string): Layout {
  const collapsed = layout.collapsed ?? []
  return { ...layout, collapsed: collapsed.includes(id) ? collapsed.filter(k => k !== id) : [...collapsed, id] }
}

export function toggle(layout: Layout, id: string) {
  const hidden = layout.hidden.includes(id) ? layout.hidden.filter(k => k !== id) : [...layout.hidden, id]
  return { ...layout, hidden }
}
