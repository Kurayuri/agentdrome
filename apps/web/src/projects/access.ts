import { findAction, projectAction, type Action, type Snapshot } from '../contracts'
import type { Dashboard } from '../dashboard'

export type Target = 'codex' | 'agy'

export function operation(ctx: Pick<Dashboard, 'actions' | 'snapshot' | 'local'>, app: Target, id: string, effect: 'read' | 'write') {
  const { snapshot, actions, local } = ctx
  if (!snapshot.node.online || snapshot.node.id !== local.id || !snapshot.supports_expected_plugin) return
  const action = findAction(actions, id, app)
  if (
    !action ||
    action.app !== app ||
    action.capability.version !== 1 ||
    action.capability.effect !== effect ||
    action.capability.visibility !== 'local' ||
    !projectAction(id) ||
    action.plugin !== id.split('.')[0]
  )
    return
  if (
    !snapshot.plugins.some(
      (p) => p.manifest.id === action.plugin && p.enabled && p.builtin && p.status === 'ready' && !p.missing_grants?.length,
    )
  )
    return
  return action
}

export function hasWorkspace(snapshot: Snapshot, actions: Action[]) {
  const ctx = { local: snapshot.node, snapshot, actions }
  const targets: Target[] = ['codex', 'agy']
  return targets.some(app => ['mcp.list', 'resources.list', 'projects.list'].some(id => operation(ctx, app, id, 'read')))
}
