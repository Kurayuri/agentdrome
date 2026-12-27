import { createContext, useContext } from 'react'
import { queryOptions, useQueries, useQuery } from '@tanstack/react-query'
import { nativeExtension } from './native/actions'
import { findAction } from './contracts'
import type { Action, Fields, Host, Request, Snapshot } from './contracts'
import type { Api } from './api'
import type { Panel } from './management/Navigation'

export interface Dashboard {
  api: Api
  local: Host
  nodes: Host[]
  snapshot: Snapshot
  /** Browser receipt time for this snapshot. Views requiring fresh authorization reject missing times. */
  snapshotUpdatedAt?: number
  actions: Action[]
  conflicts: Action[][]
  alternatives: Action[][]
  launch: (request: Request) => void
  openManagement?: (panel?: Panel) => void
  switchTo: (host: Host) => void
}

export const Workspace = createContext<Dashboard | null>(null)

export function useDashboard() {
  const value = useContext(Workspace)
  if (!value) throw new Error('Dashboard provider missing')
  return value
}

export function useAudit() {
  const {
    api,
    snapshot: { node },
  } = useDashboard()
  return useQuery({
    queryKey: ['audit', node.id],
    queryFn: ({ signal }) => api.audit(node.id, signal),
    enabled: node.online,
    select: (data) => data.entries,
  })
}

// Assignment reads depend on the account plugin and its provider directory.
// Views and notifications may share data only while both bindings still match.
export function topologyKey(snapshot: Snapshot, actions: Action[], action: Action | undefined, input: Fields = {}) {
  const base = ['read', snapshot.node.id, action?.plugin, 'account.topology', '', 'default', input]
  if (!snapshot.supports_expected_plugin) return base
  const owner = (source?: Action) => {
    const plugin = snapshot.plugins.find(p => p.manifest.id === source?.plugin)
    return plugin && [plugin.manifest.id, plugin.manifest.version, plugin.manifest.protocol,
      source?.capability.version, plugin.grants, plugin.missing_grants]
  }
  const bindings = snapshot.bindings.filter(b => b.capability === 'account.topology' || b.capability === 'provider.list')
  return [...base, JSON.stringify([snapshot.host_version, owner(action), owner(findAction(actions, 'provider.list')), bindings])]
}

function readOptions<T>(dashboard: Dashboard, action: Action | undefined, input: Fields, enabled: boolean) {
  const {
    api,
    snapshot: { node },
  } = dashboard
  const topology = action?.capability.id === 'account.topology' && !action.app && action.instance === 'default'
  return queryOptions({
    queryKey: topology ? topologyKey(dashboard.snapshot, dashboard.actions, action, input)
      : ['read', node.id, action?.plugin, action?.capability.id, action?.app, action?.instance, input],
    ...(topology ? { staleTime: 0, gcTime: 0 } : {}),
    enabled: enabled && node.online && action?.capability.effect === 'read',
    queryFn: ({ signal }) => {
      if (!action) throw new Error('未找到可用能力')
      const pinned = nativeExtension(action) || action.capability.id === 'account.topology'
      if (pinned && dashboard.snapshot.supports_expected_plugin)
        return api.read<T>(node.id, action, input, signal, dashboard.local.id)
      return api.read<T>(node.id, action, input, signal)
    },
  })
}

export function useRead<T>(id: string, input: Fields = {}, enabled = true) {
  const dashboard = useDashboard()
  const action = findAction(dashboard.actions, id)
  const query = useQuery(readOptions<T>(dashboard, action, input, enabled))
  return { ...query, supported: action?.capability.effect === 'read' }
}

export function useReadEach<T>(id: string, instance?: string, app?: string | null) {
  const dashboard = useDashboard()
  const available = dashboard.actions.filter(
    (a) =>
      a.capability.id === id &&
      a.capability.effect === 'read' &&
      (!instance || a.instance === instance) &&
      app !== null &&
      (!app || a.app === app),
  )
  const queries = useQueries({
    queries: available.map((action) => readOptions<T>(dashboard, action, {}, true)),
  })
  return queries.map((query, i) => ({ ...query, action: available[i] }))
}
