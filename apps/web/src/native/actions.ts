import { discover, findAction, type Action, type Snapshot } from '../contracts'
import { legacyApp, nativeApps } from './catalog'

// The catalog describes account and protocol choices. Only the host's
// protected target group can identify an implementation of native operations.
const operations = {
  'account.status': ['read', 'public'],
  'account.login': ['read', 'public'],
  'account.verify': ['read', 'local'],
  'instance.list': ['read', 'local'],
  'instance.save': ['write', 'local'],
  'instance.remove': ['write', 'local'],
  'provider.activate': ['write', 'public'],
  'provider.deactivate': ['write', 'public'],
  'provider.selection': ['read', 'local'],
  'provider.rollback': ['write', 'local'],
} as const

export const nativeExtension = (a: Action) =>
  !legacyApp(a.app) && Object.hasOwn(operations, a.capability.id)

export function authorized(snapshot: Snapshot, local: boolean, actions: Action[], action: Action) {
  if (!nativeExtension(action)) return true
  const { app, plugin, capability } = action
  const [effect, visibility] = operations[capability.id as keyof typeof operations]
  if (!local || !snapshot.node.online || snapshot.node.role !== 'standalone' ||
    snapshot.supports_expected_plugin !== true || !app || action.instance !== 'default' ||
    capability.effect !== effect || capability.visibility !== visibility || capability.version !== 1) return false
  const group = snapshot.groups?.find((g) => g.scope === 'target' &&
    g.members.includes('provider.activate') && g.members.includes('instance.list'))
  if (!group?.target_owners || !Object.hasOwn(group.target_owners, app) || group.target_owners[app] !== plugin)
    return false
  const entry = snapshot.plugins.find((p) => p.manifest.id === plugin)
  if (!entry?.enabled || entry.status !== 'ready' || entry.missing_grants?.length ||
    !entry.manifest.apps.includes(app) || !entry.manifest.instances.includes('default')) return false
  // Login/status are separate bindings; a catalog cannot delegate them.
  for (const id of ['provider.activate', 'instance.list', capability.id]) {
    const [effect, visibility] = operations[id as keyof typeof operations]
    if (!actions.some((a) => a.app === app && a.instance === 'default' && a.plugin === plugin &&
      a.capability.id === id && a.capability.version === 1 &&
      a.capability.effect === effect && a.capability.visibility === visibility)) return false
  }
  return ['account.save', 'provider.save'].every((id) => {
    const save = findAction(actions, id)?.capability
    return save?.visibility === 'local' && save.effect === 'write' &&
      nativeApps(save.input_schema).some((item) => item.app === app && item.native)
  })
}

// Apply the same boundary before automatic reads, plugin buttons, the command
// palette and the normal pages. Keep generic registry resolution independent.
export function consoleDiscovery(snapshot: Snapshot, local: boolean) {
  const resolved = discover(snapshot, local)
  const owners = snapshot.groups?.find((g) =>
    g.scope === 'target' && g.members.includes('provider.activate'))?.target_owners
  const allowed = (action: Action) => {
    // A managed CLI is not a daemon. Do not attach a third party's process
    // controls to a registered native profile with the same application ID.
    if (owners && !legacyApp(action.app) && Object.hasOwn(owners, action.app) &&
      action.capability.id.startsWith('runtime.')) return false
    return authorized(snapshot, local, resolved.actions, action)
  }
  return {
    ...resolved,
    actions: resolved.actions.filter(allowed),
    alternatives: resolved.alternatives.filter((group) => !group.some(nativeExtension)),
    conflicts: resolved.conflicts.filter((group) => !group.some(nativeExtension)),
  }
}
