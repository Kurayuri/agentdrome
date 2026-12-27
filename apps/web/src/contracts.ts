import { appName } from './applications'
export { appName }
export type Fields = Record<string, unknown>
export const projectAction = (id: string) => /^(mcp|resources|projects)\./.test(id)

export interface Schema {
  'x-native-apps'?: unknown
  'x-presentation'?: unknown
  'x-host-roles'?: unknown
  type?: string
  title?: string
  description?: string
  properties?: Record<string, Schema>
  items?: Schema
  required?: string[]
  enum?: (string | number | boolean)[]
  default?: unknown
  format?: string
  writeOnly?: boolean
  minimum?: number
  maximum?: number
  minLength?: number
  maxLength?: number
}

export interface Host {
  id: string
  name: string
  role: 'standalone' | 'hub' | 'node'
  online: boolean
  last_seen: number
}

export interface Capability {
  id: string
  title: string
  description: string
  version: number
  effect: 'read' | 'write' | 'refresh'
  visibility: 'public' | 'local' | 'private'
  resource: string
  input_schema: Schema
  output_schema: Schema
  presentation: string
}

export interface Plugin {
  package_id?: string
  manifest: {
    id: string
    name: string
    version: string
    protocol: number
    description: string
    apps: string[]
    instances: string[]
    capabilities: Capability[]
    /** Optional, untrusted hints. Validated against the selected actions at render time. */
    navigation?: unknown
    requires: string[]
    permissions: string[]
  }
  enabled: boolean
  grants?: string[]
  missing_grants?: string[]
  status: 'ready' | 'disabled' | 'failed' | 'pending'
  error?: string
  builtin: boolean
}

export interface Binding {
  capability: string
  plugin: string
  app: string
  instance: string
}

export interface BindingGroup {
  scope: 'global' | 'application' | 'target'
  members: string[]
  target_owners?: Record<string, string | null>
}

export interface SuiteMember {
  recommended: string
  capability: string
  app: string
  version: number
  optional: boolean
  included: boolean
  selected: string | null
  explicit: boolean
  status: Plugin['status'] | 'missing'
  shared_by: string[]
  plugin_version?: string
  dependencies?: string[]
  grants?: string[]
  missing_grants?: string[]
  compatible?: boolean
}

export interface Suite {
  id: string
  name: string
  version: string
  protocol: number
  installed_version: string | null
  views: string[]
  members: SuiteMember[]
}

export interface ExecutionCounts {
  runtime: 'builtin' | 'process_v1' | 'cordis'
  plugin: string | null
  calls: number
  active: number
  succeeded: number
  failed: number
  restarts: number
  average_us: number
  last_error: string | null
  errors: Record<string, number>
}

export interface ScriptStatus {
  plugin: string
  generation: number
  state: 'starting' | 'ready' | 'waiting_runtime' | 'waiting_service' | 'backoff' | 'paused'
  attempts: number
  retry_in_ms: number | null
  last_error: string | null
  retryable: boolean
  scopes: number
}

export interface Diagnostics {
  checked: number
  metrics?: {
    runtimes: ExecutionCounts[]
    plugins: ExecutionCounts[]
    omitted_calls: number
    omitted_restarts: number
  }
  scripts?: {
    mode: 'cli' | 'service' | 'stopped'
    generation: number
    plugins: ScriptStatus[]
  }
  issues: {
    code: string
    app?: string
    instance?: string
    capability?: string
    capabilities?: string[]
    plugin?: string
    repair: string
    detail?: string
  }[]
}

export interface Snapshot {
  registry_generation?: number
  host_version?: string
  supports_expected_plugin?: boolean
  suites?: Suite[]
  node: Host
  nodes: Host[]
  plugins: Plugin[]
  bindings: Binding[]
  groups?: BindingGroup[]
  requires_transfer?: string[]
}

export interface Audit {
  id: string
  at: number
  capability: string
  app: string
  instance: string
  plugin: string
  status: string
  message: string
}

export interface Action {
  group?: BindingGroup
  capability: Capability
  app: string
  instance: string
  plugin: string
}

export type Reply =
  | { status: 'ok'; result: unknown }
  | { status: 'preview'; result: unknown; operation_id: string }

export type Option = { label: string; value: string; app?: string; kind?: string; custody?: string }

/** Ephemeral directory binding for a review, never part of an RPC or persisted. */
export type QuotaFailure = {
  at?: number
  directory: string
  version: string
  id: string
  revision: string
  provider?: string
  pool?: string
}

export interface Request {
  action: Action
  input?: Fields
  title?: string
  options?: Record<string, Option[]>
  fixed?: boolean
  /** Display check for a managed provider's login command. Never submitted. */
  accountRef?: string
  /** Local verification context. Observation times never enter the RPC input. */
  loginReview?: { node: string; version: string; failure?: QuotaFailure }
}

export const roleName = (role: Host['role']) => ({ standalone: '单机', hub: '中心', node: '节点' })[role]
export const scope = ({ app, instance }: Pick<Action, 'app' | 'instance'>) =>
  [appName(app), instance && instance !== 'default' ? instance : ''].filter(Boolean).join(' · ')

export function visible(cap: Capability, local: boolean, role?: Host['role']) {
  // Reading conversation text requires an independent, expiring local grant.
  if (cap.id?.startsWith('sessions.') || cap.id?.startsWith('session_migration.')) return false
  if (['runtime.launch', 'runtime.transcripts'].includes(cap.id)) return false
  // Account snapshots are exchanged by the local CLI only. A misdeclared
  // manifest must not expose a transfer action in the command palette.
  if (['account.snapshot', 'account.restore', 'plugin.replace'].includes(cap.id)) return false
  const roles = cap.input_schema?.['x-host-roles']
  if (roles !== undefined && (!Array.isArray(roles) || !role || !roles.includes(role))) return false
  return cap.visibility === 'public' || (cap.visibility === 'local' && local)
}

export function actionKey(action: Action) {
  return JSON.stringify([action.capability.id, action.app, action.instance])
}

// The host chooses group membership. Older snapshots leave bindings independent.
export const bindingGroup = (snapshot: Snapshot, id: string) =>
  snapshot.groups?.find((g) => g.members.includes(id))

export function bindingFor({ capability, plugin, app, instance, group }: Action): Binding {
  const global = group?.scope === 'global'
  return { capability: capability.id, plugin, app: global ? '' : app, instance: global ? '' : instance }
}

// The host can reserve the default route for an application's persistent
// profiles. A redacted or unavailable owner must never select an alternative.
function targetOwner(group: BindingGroup | undefined, app: string) {
  const owners = group?.scope === 'target' ? group.target_owners : undefined
  if (!owners || !Object.hasOwn(owners, app)) return undefined
  return typeof owners[app] === 'string' ? owners[app] : null
}

function choose(options: Action[], bindings: Binding[], fallback: string | null | undefined) {
  const { capability, app, instance, group } = options[0]
  const family = bindings.filter((b) =>
    group ? group.members.includes(b.capability) : b.capability === capability.id,
  )
  // An old per-app binding must be repaired before a global store can serve
  // reads. Do not direct a form to a different implementation in the meantime.
  if (group?.scope === 'global' && family.some((b) => b.app || b.instance)) return
  const matches = family.filter((b) => !b.app || b.app === app)
  if (group?.scope === 'application' && matches.some((b) => b.instance && b.instance !== 'default')) return
  const ordered = matches
    .filter((b) => !b.instance || b.instance === instance)
    .sort((a, b) => specificity(b) - specificity(a))
  const best = ordered[0]
  if (!best && fallback !== undefined) return options.find((a) => a.plugin === fallback)
  if (!best) return options.length === 1 ? options[0] : undefined
  if (ordered.some((b) => specificity(b) === specificity(best) && b.plugin !== best.plugin)) return
  return options.find((a) => a.plugin === best.plugin)
}

// Bindings select an implementation, never a different contract. A conflict is
// resolved by the operator, never by picking the first plugin returned.
export function discover(snapshot: Snapshot, local: boolean) {
  const targets = new Map<string, Action>()
  const ready = snapshot.plugins.filter((p) => p.enabled && p.status === 'ready' && p.manifest.protocol === 1)
  for (const { manifest } of ready) {
    for (const capability of manifest.capabilities) {
      if (!visible(capability, local, snapshot.node.role) || capability.version !== 1) continue
      const group = bindingGroup(snapshot, capability.id)
      const apps = manifest.apps.length ? manifest.apps : ['']
      const instances = manifest.instances.length ? manifest.instances : ['default']
      for (const app of apps) {
        for (const instance of instances) {
          if (group?.scope === 'application' && (!app || instance !== 'default')) continue
          // The native manifest covers the desktop as well, but these local
          // login checks are defined only for the default CLI instance.
          if (['account.verify', 'account.verify_default'].includes(capability.id) && instance !== 'default')
            continue
          if (capability.id === 'account.verify_default' && (app !== 'codex' || !local)) continue
          const action = { capability, plugin: manifest.id, app, instance, group }
          targets.set(actionKey(action), action)
        }
      }
    }
  }
  const actions: Action[] = []
  const conflicts: Action[][] = []
  const alternatives: Action[][] = []
  for (const { capability, app, instance, group } of targets.values()) {
    const options = ready.flatMap(({ manifest }) => {
      if (app && manifest.apps.length && !manifest.apps.includes(app)) return []
      if (manifest.instances.length && !manifest.instances.includes(instance)) return []
      const offered = manifest.capabilities.find(
        (c) => c.id === capability.id && c.version === 1 && visible(c, local, snapshot.node.role),
      )
      return offered ? [{ capability: offered, plugin: manifest.id, app, instance, group }] : []
    })
    const fallback = targetOwner(group, app)
    const selected = choose(options, snapshot.bindings, fallback)
    // A binding alone cannot move protected profiles. Do not offer a
    // replacement or an apparent conflict the ordinary bind form cannot fix.
    if (fallback !== undefined) {
      if (selected) actions.push(selected)
      continue
    }
    if (selected) {
      actions.push(selected)
      if (options.length > 1) alternatives.push(options.filter((a) => a.plugin !== selected.plugin))
    } else conflicts.push(options)
  }
  return { actions, conflicts, alternatives }
}

function specificity(binding: Binding) {
  return Number(!!binding.app) * 2 + Number(!!binding.instance)
}

export function findAction(actions: Action[], id: string, app = '', instance = 'default') {
  const candidates = actions.filter((a) => a.capability.id === id && a.instance === instance)
  return (
    candidates.find((a) => a.app === app) ??
    candidates.find((a) => !a.app && targetOwner(a.group, app) === undefined)
  )
}

export function record(value: unknown): value is Fields {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}
