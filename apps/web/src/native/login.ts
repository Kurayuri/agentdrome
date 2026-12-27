import type { QueryClient } from '@tanstack/react-query'
import { findAction, record, type Action } from '../contracts'
import type { Dashboard } from '../dashboard'
import { nativeExtension } from './actions'

export type ManagedLogin = { id: string; revision?: number }
export const validRevision = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value > 0

// A desktop-only adapter exposes the default client with an empty input
// contract. Never infer support for managed directories from the app ID.
export function supportsAccount(action: Action) {
  if (nativeExtension(action)) return true
  const properties = action.capability.input_schema?.properties
  return properties?.account_id?.type === 'string' &&
    (action.capability.id !== 'account.verify' || properties.account_revision?.type === 'integer')
}

export function localLogin(
  dashboard: Dashboard,
  app: string,
  id: 'account.login' | 'account.verify' | 'account.verify_default' = 'account.login',
) {
  const { actions, local, snapshot } = dashboard
  const action = findAction(actions, id, app)
  const plugin = app === 'codex' ? 'codex' : app === 'agy' ? 'antigravity' : undefined
  if (
    !action || !plugin || action.plugin !== plugin || action.app !== app ||
    action.capability.version !== 1 || action.capability.effect !== 'read' ||
    snapshot.node.id !== local.id || !snapshot.node.online ||
    !snapshot.plugins?.some((p) => p.builtin && p.enabled && p.status === 'ready' &&
      p.manifest.protocol === 1 && p.manifest.id === plugin && !p.missing_grants?.length)
  ) return
  const localRead = action.capability.visibility === 'local'
  if (id === 'account.verify_default') return app === 'codex' && localRead ? action : undefined
  if (id === 'account.verify') return localRead ? action : undefined
  return localRead || action.capability.visibility === 'public' ? action : undefined
}

// Re-read local status and the target directory on screens that use them.
// Never refresh the upstream, clear previous quota failures or refetch peers.
export function refreshLogin(client: QueryClient, node: string, app: string, staleAccount = false) {
  void client.invalidateQueries({
    predicate: ({ queryKey: [kind, host, , id, application, instance] }) =>
      kind === 'read' && host === node && instance === 'default' && (
        (application === app && (id === 'account.status' || id === 'quota.targets')) ||
        (staleAccount && id === 'account.list')
      ),
  })
}

const outcomes = new Set([
  'authenticated', 'verified', 'unverified', 'login_mismatch', 'auth_expired',
  'signed_out', 'binding_changed', 'binding_missing', 'unavailable',
])

export function loginVerdict(data: unknown, action: Action, account?: ManagedLogin) {
  if (
    !record(data) || data.app !== action.app || data.instance !== 'default' ||
    data.scope !== (account ? 'managed_cli' : 'current_login') ||
    data.account_id !== account?.id || typeof data.status !== 'string' || !outcomes.has(data.status) ||
    typeof data.login_status !== 'string' ||
    !['authenticated', 'signed_out', 'auth_expired', 'unavailable', 'unknown'].includes(data.login_status) ||
    typeof data.message !== 'string' || data.verified !== (data.status === 'verified') ||
    (data.verified && (!account || (!nativeExtension(action) && action.app !== 'codex') ||
      data.login_status !== 'authenticated')) ||
    (data.status === 'authenticated' && (account || data.login_status !== 'authenticated')) ||
    (!account && data.account_revision !== undefined)
  ) return
  const stale = data.status === 'binding_changed' || data.status === 'binding_missing'
  if (stale && (!account || data.login_status !== 'unknown')) return
  if (account && !stale && data.account_revision !== account.revision) return
  return {
    status: data.status, login: data.login_status, message: data.message,
    at: Math.floor(Date.now() / 1000), stale,
  }
}
