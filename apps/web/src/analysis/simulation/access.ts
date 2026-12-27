import { findAction } from '../../contracts'
import type { Dashboard } from '../../dashboard'

export type Client = 'codex' | 'agy'

export function available(ctx: Pick<Dashboard, 'local' | 'snapshot' | 'actions'>, app: Client) {
  const { snapshot, local, actions } = ctx
  if (!snapshot.node.online || snapshot.node.id !== local.id || !snapshot.supports_expected_plugin) return
  const action = findAction(actions, 'simulation.compare', app)
  const trusted = snapshot.plugins.some(
    (p) =>
      p.builtin &&
      p.enabled &&
      p.status === 'ready' &&
      p.manifest.id === 'simulation' &&
      p.manifest.requires?.length === 0 &&
      p.manifest.permissions?.length === 0,
  )
  if (
    trusted &&
    action?.plugin === 'simulation' &&
    action.app === app &&
    action.capability.visibility === 'local' &&
    action.capability.effect === 'read'
  )
    return action
}
