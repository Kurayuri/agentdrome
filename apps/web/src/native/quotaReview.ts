import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useQueryClient, type QueryState } from '@tanstack/react-query'
import { findAction, type QuotaFailure } from '../contracts'
import { useDashboard, type Dashboard } from '../dashboard'
import type { QuotaTarget } from '../quota'
import type { ManagedLogin } from './login'

const lifetime = 3600

function recent(at: number) {
  const now = Math.floor(Date.now() / 1000)
  return Number.isSafeInteger(at) && at <= now && now < at + lifetime
}

// A standing page need not re-render at the one-hour boundary. Check the clock
// on every action too, since a suspended tab may not have run its timer yet.
export function useRecentFailure(at?: number) {
  const [expired, setExpired] = useState<number>()
  useEffect(() => {
    if (at === undefined || !recent(at)) return
    const timer = window.setTimeout(() => setExpired(at), (at + lifetime) * 1000 - Date.now())
    return () => window.clearTimeout(timer)
  }, [at])
  return at === undefined || (expired !== at && recent(at))
}

function catalog(dashboard: Dashboard, app: string) {
  const action = findAction(dashboard.actions, 'quota.targets', app)
  if (!action || action.app !== app || action.capability.effect !== 'read') return
  const plugin = dashboard.snapshot.plugins.find((p) => p.manifest.id === action.plugin)
  if (plugin?.enabled && plugin.status === 'ready' && !plugin.missing_grants?.length) return plugin.manifest
}

export function quotaFailure(dashboard: Dashboard, target: QuotaTarget, at?: number): QuotaFailure | undefined {
  const source = catalog(dashboard, target.app)
  if (!source) return
  return {
    directory: source.id, version: source.version, id: target.id, revision: target.revision,
    provider: target.provider_ref, pool: target.pool_ref, at,
  }
}

type Directory = QueryState<{ targets: QuotaTarget[] }> | undefined

function stillCurrent(
  state: Directory, dashboard: Dashboard, app: string, account: ManagedLogin | undefined,
  failure: QuotaFailure,
) {
  const { local, snapshot } = dashboard
  const source = catalog(dashboard, app)
  if (!source || source.id !== failure.directory || source.version !== failure.version ||
      snapshot.node.id !== local.id || !snapshot.node.online) return false
  if (state?.status !== 'success' || state.fetchStatus !== 'idle' || state.isInvalidated ||
      !Array.isArray(state.data?.targets)) return false
  const targets = state.data.targets
  if (new Set(targets.map((row) => row.id)).size !== targets.length ||
      targets.some((row) => row.node !== local.id || row.app !== app || !row.id || !row.revision)) return false
  const target = targets.find((row) => row.id === failure.id)
  if (!target || target.kind !== 'native' || target.capability !== 'quota.native' || target.custody !== 'local' ||
      target.revision !== failure.revision || target.pool_ref !== failure.pool ||
      target.provider_ref !== failure.provider || target.account_ref !== account?.id ||
      target.account_revision !== account?.revision) return false
  return failure.at === undefined
    ? target.status === 'auth_expired' && target.available === false
    : recent(failure.at) && target.status === 'ready' && target.available === true
}

export function useQuotaReview(app: string, account?: ManagedLogin, failure?: QuotaFailure) {
  const dashboard = useDashboard()
  const cache = useQueryClient().getQueryCache()
  const fresh = useRecentFailure(failure?.at)
  // Observe the active directory already loaded by QuotaPanel's useReadEach.
  // Opening a review issues no new read and cannot revive a previous page.
  const read = (): Directory => {
    if (!failure) return
    const query = cache.find<{ targets: QuotaTarget[] }>({
      queryKey: ['read', dashboard.local.id, failure.directory, 'quota.targets', app, 'default', {}],
      exact: true,
    })
    return query?.isActive() ? query.state : undefined
  }
  const state = useSyncExternalStore(cache.subscribe, read)
  const valid = (value: Directory) => !failure || (fresh && stillCurrent(value, dashboard, app, account, failure))
  // A pending verification can outlive a registry refresh. Both the initial
  // click and the eventual response must use the current binding and clock.
  const latest = useRef(() => valid(read()))
  useLayoutEffect(() => { latest.current = () => valid(read()) })
  return {
    allowed: valid(state), updating: state?.fetchStatus === 'fetching', expired: !fresh,
    current: () => latest.current(),
  }
}
