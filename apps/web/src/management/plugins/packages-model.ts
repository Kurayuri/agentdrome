import { record, type Binding } from '../../contracts'

export type PackageAction = 'install' | 'upgrade' | 'rollback' | 'uninstall'
export type PackageSource = { kind: 'upload'; id: string; sha256: string } | { kind: 'staged'; id: string }
export type Member = {
  entry: string
  runtime: 'process_v1' | 'cordis'
  manifest: {
    id: string
    name: string
    version: string
    apps: string[]
    instances: string[]
    permissions: string[]
    requires: string[]
    capabilities: {
      id: string; version: number; effect: string; visibility: string; inject?: string[]
    }[]
  }
}
export interface Release {
  sha256: string
  manifest: {
    id: string; version: string; minimum_host: string; components: Member[]
    resources: { path: string; sha256: string }[]
    navigation: { title: string; plugin: string; capability: string; page?: string; queries: string[] }[]
  }
}
export type DirectoryPackages = {
  packages: { id: string; active: Release; previous?: Release }[]
  staged: { id: string }[]
}
export type Difference = { added: string[]; removed: string[] }
export interface PackagePlan {
  id: string
  action: PackageAction
  generation: number
  warning?: string
  current: Release | null
  current_verified: boolean
  next: Release | null
  sha256: string | null
  size: number | null
  drain: string[]
  components: {
    id: string; action: 'add' | 'replace' | 'keep' | 'remove'
    current_grants: string[]; next_grants: string[]
    enabled: boolean; next_enabled: boolean
    permissions: Difference; requires: Difference; bindings: Binding[]
  }[]
}

const text = (value: unknown): value is string => typeof value === 'string'
const texts = (value: unknown) => Array.isArray(value) && value.every(text)
const hash = (value: unknown) => text(value) && /^[a-f0-9]{64}$/.test(value)
const difference = (value: unknown) => record(value) && texts(value.added) && texts(value.removed)
const integer = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value)

function member(item: unknown): item is Member {
  if (!record(item) || !record(item.manifest) || !text(item.entry) ||
      (item.runtime !== 'process_v1' && item.runtime !== 'cordis')) return false
  const m = item.manifest
  return text(m.id) && m.id.length > 0 && text(m.version) && text(m.name) && texts(m.apps) && texts(m.instances) &&
    texts(m.permissions) && texts(m.requires) && Array.isArray(m.capabilities) && m.capabilities.every(cap =>
      record(cap) && text(cap.id) && Number.isSafeInteger(cap.version) && text(cap.effect) && text(cap.visibility) &&
      (cap.inject === undefined || texts(cap.inject)))
}

function release(value: unknown, id: string): value is Release {
  if (!record(value) || !hash(value.sha256) || !record(value.manifest)) return false
  const m = value.manifest
  if (!Array.isArray(m.components) || !m.components.length || !m.components.every(member) ||
      !Array.isArray(m.resources) || !m.resources.every(r => record(r) && text(r.path) && hash(r.sha256))) return false
  const files = new Set(m.resources.map(r => r.path))
  const ids = new Set(m.components.map(c => c.manifest.id))
  return m.format === 1 && id.length > 0 && m.id === id && text(m.version) && text(m.minimum_host) &&
    files.size === m.resources.length && ids.size === m.components.length &&
    m.components.every(c => files.has(c.entry)) &&
    Array.isArray(m.navigation) && m.navigation.every(n => record(n) && text(n.title) && text(n.plugin) &&
      text(n.capability) && (!n.page || text(n.page)) && texts(n.queries))
}

export function inventory(value: unknown): value is DirectoryPackages {
  return record(value) && Array.isArray(value.packages) && Array.isArray(value.staged) &&
    value.staged.every(row => record(row) && text(row.id)) &&
    value.packages.every(row => record(row) && text(row.id) && release(row.active, row.id) &&
      (!row.previous || release(row.previous, row.id)))
}

export const packageChange = (action: string) => /^plugins\.package_(install|upgrade|rollback|uninstall)$/.test(action)

// The confirmation must have a complete report for the selected target and
// operation. Avoid showing a partial plan if the peer speaks another version.
export function validPlan(plan: unknown, node: string, action?: string): plan is PackagePlan {
  if (!record(plan) || !text(plan.id) || !text(plan.action) || plan.node !== node ||
      !(action ? packageChange(action) && action === 'plugins.package_' + plan.action :
        plan.action === 'install' || plan.action === 'upgrade')) return false
  const { current, next, id } = plan
  if (plan.action === 'install' ? current !== null : !release(current, id)) return false
  if (plan.action === 'uninstall' ? next !== null || plan.sha256 !== null :
    !release(next, id) || next.sha256 !== plan.sha256 || !integer(plan.size) || plan.size <= 0) return false
  const ids = new Set([current, next].flatMap(r => release(r, id) ? r.manifest.components.map(c => c.manifest.id) : []))
  return plan.ready === true && plan.data_retained === true && plan.changes_bindings === false &&
    (plan.warning === undefined || text(plan.warning)) &&
    integer(plan.generation) && plan.generation >= 0 && typeof plan.current_verified === 'boolean' && texts(plan.drain) &&
    Array.isArray(plan.components) && plan.components.length === ids.size &&
    plan.components.every(row => record(row) && text(row.id) && ids.delete(row.id) &&
      text(row.action) && ['add', 'replace', 'keep', 'remove'].includes(row.action) &&
      typeof row.enabled === 'boolean' && typeof row.next_enabled === 'boolean' &&
      texts(row.current_grants) && texts(row.next_grants) && difference(row.permissions) && difference(row.requires) &&
      Array.isArray(row.bindings) && row.bindings.every(b => record(b) && text(b.capability) &&
        text(b.app) && text(b.instance)))
}
