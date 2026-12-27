import { record, type Fields } from '../../contracts'

type Step = { plugin: string | null; capability: string; version: number }
export interface Endpoint {
  plugin: string | null
  status: 'ready' | 'waiting' | 'disabled' | 'unavailable'
  reason: string | null
  chain: Step[]
  chain_omitted: number
}
export const kinds = { pause: '暂停', resume: '恢复', switch: '切换实现', change: '其他变化' }
export interface Change {
  app: string
  instance: string
  scope: 'target' | 'application' | 'global'
  capability: string
  version: number
  kind: keyof typeof kinds
  reason: string
  before: Endpoint
  after: Endpoint
}
export interface Impact {
  registry_digest: string
  summary: Record<Change['kind'] | 'authorization', number>
  changes: Change[]
  grants: { plugin: string; added: string[]; removed: string[] }[]
  complete: boolean
  omitted: number
}
type Scope = { app: string; instance?: string }

const id = (v: unknown) => typeof v === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(v)
const count = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0
const ids = (v: unknown) => Array.isArray(v) && v.every(id)

function endpoint(v: unknown, capability: string) {
  return record(v) && (v.plugin === null || id(v.plugin)) && (v.reason === null || id(v.reason)) &&
    typeof v.status === 'string' && ['ready', 'waiting', 'disabled', 'unavailable'].includes(v.status) &&
    count(v.chain_omitted) && Array.isArray(v.chain) && v.chain.length > 0 && v.chain.length <= 16 &&
    v.chain.every(p => record(p) && (p.plugin === null || id(p.plugin)) && id(p.capability) && p.version === 1) &&
    v.chain[0].plugin === v.plugin && v.chain[0].capability === capability
}

function change(v: unknown, scope?: Scope): v is Change {
  if (!record(v) || typeof v.capability !== 'string' || !id(v.capability) || v.version !== 1 ||
      typeof v.kind !== 'string' || !Object.hasOwn(kinds, v.kind) || !id(v.reason) ||
      !(v.app === '' || id(v.app)) || !id(v.instance)) return false
  if (scope && (scope.app !== v.app || (scope.instance !== undefined && scope.instance !== v.instance))) return false
  const address = v.scope === 'target' || (v.scope === 'application' && !!v.app && v.instance === 'default') ||
    (v.scope === 'global' && !v.app && v.instance === 'default')
  return address && endpoint(v.before, v.capability) && endpoint(v.after, v.capability)
}

// The target may stop its traversal or omit detail within its byte budget.
// Check exactly the counts it returned, never infer that missing rows are safe.
export function validImpact(v: unknown, node: string, scope?: Scope): v is Impact {
  if (!record(v) || v.node !== node || typeof v.registry_digest !== 'string' ||
      !/^[a-f0-9]{64}$/.test(v.registry_digest) || !record(v.summary) ||
      typeof v.complete !== 'boolean' || !count(v.omitted) || (v.complete && v.omitted > 0) ||
      !Array.isArray(v.changes) || !Array.isArray(v.grants) || v.changes.length + v.grants.length > 256 ||
      (scope && (v.grants.length || v.summary.authorization !== 0)) ||
      !v.grants.every(row => record(row) && id(row.plugin) && ids(row.added) && ids(row.removed))) return false
  const visible = { pause: 0, resume: 0, switch: 0, change: 0, authorization: v.grants.length }
  for (const row of v.changes) {
    if (!change(row, scope)) return false
    visible[row.kind]++
  }
  let omitted = 0
  for (const [key, n] of Object.entries(visible)) {
    const total = v.summary[key]
    if (!count(total) || total < n) return false
    omitted += total - n
  }
  return omitted === v.omitted
}

const direct = new Set([
  'plugins.enable', 'plugins.disable', 'plugins.authorize', 'plugins.suite', 'plugins.uninstall', 'plugins.rollback',
  'plugins.bind', 'plugins.unbind', 'plugins.bind_application', 'plugins.unbind_application',
  'plugins.global_bind', 'plugins.global_unbind', 'plugins.bind_default',
  'plugins.package_install', 'plugins.package_upgrade', 'plugins.package_rollback', 'plugins.package_uninstall',
  'handoff.accounts', 'handoff.providers', 'handoff.pricing', 'handoff.telemetry', 'handoff.sync', 'handoff.managed',
])

function defaultReview(review: Fields) {
  if (typeof review.warning !== 'string' || !review.warning.trim() ||
      !Array.isArray(review.bindings) || review.bindings.length !== 1) return false
  const [row] = review.bindings
  if (!record(row) || row.app !== '' || row.instance !== 'default' || !id(row.capability) || !id(row.plugin)) return false
  const { binding } = review
  return binding === undefined || (record(binding) && binding.app === row.app && binding.instance === row.instance &&
    binding.plugin === row.plugin && binding.capability === row.capability)
}

export function extractImpact(action: string, review: Fields, node: string, target: Required<Scope>) {
  const nested = action === 'plugins.install' || action === 'plugins.upgrade'
  if (!nested && !direct.has(action)) return { details: review }
  const source = nested && record(review.program) ? review.program : review
  const { impact, ...rest } = source
  const details = source === review ? rest : { ...review, program: rest }
  // This action has no legacy version without an impact report. Check the
  // fixed binding itself, then allow dependency changes on any application.
  if (action === 'plugins.bind_default' && (!defaultReview(review) || !Object.hasOwn(source, 'impact')))
    return { details, invalid: true }
  if (!Object.hasOwn(source, 'impact')) return { details, missing: true }
  const scope = action === 'plugins.bind' || action === 'plugins.unbind' ? target :
    action.endsWith('_application') || action === 'handoff.managed' ? { app: target.app } : undefined
  return validImpact(impact, node, scope) ? { details, report: impact } : { details, invalid: true }
}
