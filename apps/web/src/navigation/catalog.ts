import { views } from '../analysis/views'
import { available as canCompare } from '../analysis/simulation/access'
import { hasWorkspace } from '../projects/access'
import { readerVersion } from '../reader/protocol'
import { record, type Action, type Snapshot } from '../contracts'
import type { Entry } from './packages'

// This is the host's route catalog. Only the host can register a React component.
export const defaults = [
  { id: 'home', label: '总览' },
  { id: 'devices', label: '设备与运行' },
  { id: 'identity', label: '身份与服务' },
  { id: 'gateway', label: '网关' },
  { id: 'data', label: '数据' },
  { id: 'workspace', label: '工作空间' },
  { id: 'automation', label: '自动化' },
  { id: 'extensions', label: '扩展' },
  { id: 'system', label: '系统' },
]

export type Group = { id: string; label: string }
export type Contribution = {
  plugin: string
  actions: Action[]
  packageEntry?: Entry
  viewKey?: string
  native?: 'proxy' | 'callers' | 'models' | 'simulation'
}
export interface Page {
  id: string
  group: string
  label: string
  title: string
  icon: string
  order: number
  contribution?: Contribution
}
export type Catalog = { groups: Group[]; pages: Page[] }

function page(id: string, group: string, label: string, icon: string, order: number, title = label): Page {
  return { id, group, label, icon, order, title }
}

const common = [
  page('overview', 'home', '概览', 'overview', 10, '运行概览'),
  page('nodes', 'devices', '节点管理', 'network', 10),
  page('agents', 'devices', 'Agent 实例', 'cpu', 20),
  page('accounts', 'identity', '账号与供应商', 'users', 10),
  page('usage', 'data', '用量与配额', 'usage', 10),
  page('analysis', 'data', '分析看板', 'chart', 20),
  page('plugins', 'system', '插件管理', 'boxes', 10),
  page('audit', 'system', '操作记录', 'history', 20),
  page('settings', 'system', '本机设置', 'settings', 30),
]

const trusted = [
  { route: 'p/proxy/local', capability: 'proxy.status', native: 'proxy' },
  { route: 'p/callers/limits', capability: 'caller.list', native: 'callers' },
  { route: 'p/models/catalog', capability: 'model.list', native: 'models' },
  { route: 'p/simulation/compare', capability: 'simulation.compare', native: 'simulation' },
] as const

export const identifier = (value: unknown): value is string =>
  typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$/.test(value)

export const plainLabel = (value: unknown): value is string =>
  typeof value === 'string' && value === value.trim() && !!value && [...value].length <= 32 &&
  !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value)

// Actions are already projected by consoleDiscovery for the current role, node,
// grants and binding. Multiple required capabilities must share a real target.
function select(available: Action[], requested: unknown) {
  if (!Array.isArray(requested) || !requested.length || requested.length > 16 ||
    !requested.every(identifier) || new Set(requested).size !== requested.length) return []
  const selected = available.filter(a => requested.includes(a.capability.id))
  if (requested.length === 1) return selected
  const capabilities = new Map<string, Set<string>>()
  const target = (a: Action) => JSON.stringify([a.app, a.instance])
  for (const action of selected) {
    const key = target(action)
    if (!capabilities.has(key)) capabilities.set(key, new Set())
    capabilities.get(key)!.add(action.capability.id)
  }
  return selected.filter(a => capabilities.get(target(a))?.size === requested.length)
}

const entryFields = new Set(['version', 'id', 'label', 'icon', 'order', 'group', 'group_label', 'capabilities', 'view'])

export function catalog(snapshot: Snapshot, actions: Action[], local: boolean, managed = false, packages: Page[] = []): Catalog {
  const pages = [...common, ...(managed ? packages : [])]
  if (local) pages.push(page('jobs', 'automation', '任务与检测', 'clock', 10))
  // Registered administrators start in the target's management panel.
  // A shortcut grants no read access. Legacy tools remain local only.
  if (managed || (local && snapshot.node.online && readerVersion(snapshot)))
    pages.push(page('reader', 'workspace', '会话阅读器', 'book', 20))
  if (managed || (local && hasWorkspace(snapshot, actions)))
    pages.push(page('projects', 'workspace', '项目配置', 'folder', 10))
  const groups: Group[] = [...defaults]
  const groupIds = new Set(groups.map(g => g.id))
  const byPlugin = new Map<string, Action[]>()
  for (const action of actions) {
    if (action.capability.version !== 1) continue
    if (!byPlugin.has(action.plugin)) byPlugin.set(action.plugin, [])
    byPlugin.get(action.plugin)!.push(action)
  }
  const reports = new Map(views(actions).filter(v => v.query && !v.reason).map(v => [v.key, v]))
  const occupied = new Set(pages.map(p => p.id))
  for (const { enabled, status, builtin, missing_grants, manifest, package_id } of snapshot.plugins) {
    const { id: plugin, navigation } = manifest
    if (package_id !== undefined || !enabled || status !== 'ready' || missing_grants?.length || manifest.protocol !== 1 ||
      !identifier(plugin) || !Array.isArray(navigation) || navigation.length > 16) continue
    const available = byPlugin.get(plugin)
    if (!available) continue
    for (const item of navigation as unknown[]) {
      if (!record(item) || item.version !== 1 || !identifier(item.id) ||
        !plainLabel(item.label) || !identifier(item.icon) || !identifier(item.group) ||
        typeof item.order !== 'number' || !Number.isInteger(item.order) || item.order < 0 || item.order > 65535 ||
        Object.keys(item).some(k => !entryFields.has(k))) continue
      const id = 'p/' + plugin + '/' + item.id
      if (occupied.has(id)) continue
      const selected = select(available, item.capabilities)
      if (!selected.length || !Array.isArray(item.capabilities)) continue
      const contribution: Contribution = { plugin, actions: selected }
      if (item.view !== undefined) {
        if (!identifier(item.view)) continue
        const key = JSON.stringify([plugin, item.capabilities[0], item.view])
        if (!reports.has(key)) continue
        contribution.viewKey = key
      } else if (builtin) {
        contribution.native = trusted.find(t => t.route === id &&
          selected.some(a => a.capability.id === t.capability && a.capability.effect === 'read'))?.native
        if (contribution.native && contribution.native !== 'models' && !local) continue
        if (contribution.native === 'simulation') {
          const ctx = { snapshot, actions, local: snapshot.node }
          if (!canCompare(ctx, 'codex') && !canCompare(ctx, 'agy')) continue
        }
      }
      let group = item.group
      if (item.group_label !== undefined) {
        if (!plainLabel(item.group_label)) continue
        group = 'p/' + plugin + '/' + item.group
        if (!groupIds.has(group)) {
          groupIds.add(group)
          groups.push({ id: group, label: item.group_label })
        }
      } else if (!defaults.some(g => g.id === group) || group === 'system' || group === 'home') {
        group = 'extensions'
      }
      pages.push({ ...page(id, group, item.label, item.icon, item.order), contribution })
      occupied.add(id)
    }
  }
  return { groups, pages: pages.sort((a, b) => a.order - b.order || a.id.localeCompare(b.id, 'en')) }
}
