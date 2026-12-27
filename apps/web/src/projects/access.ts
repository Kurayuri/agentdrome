import { findAction, projectAction, type Action, type Snapshot } from '../contracts'
import type { Dashboard } from '../dashboard'

const apps = ['codex', 'agy'] as const
const lists = ['mcp.list', 'resources.list', 'projects.list'] as const
export type Target = (typeof apps)[number]
type Access = Pick<Dashboard, 'actions' | 'snapshot' | 'local'>

export function operation(ctx: Access, app: Target, id: string, effect: 'read' | 'write') {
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

// Both the menu and the page use the same readable app/section pairs.
// Individual mutations still require their own matching write capability.
export function workspaceTargets(ctx: Access) {
  return apps.map(app => ({
    app,
    sections: lists.filter(id => operation(ctx, app, id, 'read')),
  })).filter(target => target.sections.length > 0)
}

export function hasWorkspace(snapshot: Snapshot, actions: Action[]) {
  return workspaceTargets({ local: snapshot.node, snapshot, actions }).length > 0
}
