import { useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import type { Api } from '../../api'
import { record, type Fields, type Host } from '../../contracts'
import { type Conditions, topics } from '../../notificationEvents'
import { usePreferences } from '../../notificationStore'
import { useAlerts } from '../../useAlerts'

// Browser settings belong to the credential used on this console and only
// one target. A newly registered admin never inherits an earlier opt-in.
export function preferenceKey(local: string, credential: string | undefined, target: string) {
  return credential ? [local, 'admin', credential, target].join('.') : local
}

export function conditions(value: unknown): Conditions | undefined {
  if (!record(value)) return
  const result: Conditions = new Map()
  for (const [key, state] of Object.entries(value)) {
    if (!/^[0-9a-f]{64}$/.test(key) || !(state === null || typeof state === 'boolean')) return
    result.set(key, state)
  }
  return result
}

type Options = ReturnType<typeof usePreferences>['prefs']

function Monitor({ api, node, id, prefs, at }: {
  api: Api; node: Host; id: string; prefs: Options; at: number
}) {
  const quota = prefs.low || prefs.expired
  const collection = prefs.collection
  const threshold = prefs.threshold
  const reading = useQuery({
    queryKey: ['management', node.id, 'notifications', id, quota, collection, threshold],
    enabled: node.online && (quota || collection),
    gcTime: 0, staleTime: 0, retry: false, refetchOnWindowFocus: true,
    refetchInterval: 30_000,
    queryFn: async ({ signal }) => {
      const reply = await api.management<Fields>({
        version: 1, node: node.id, command: {
          type: 'query', action: 'notifications.status', input: { quota, collection, threshold },
        },
      }, signal)
      if (reply.version !== 1 || reply.node !== node.id || !record(reply.result))
        throw new Error('无法核对提醒目标')
      return reply.result
    },
  })
  const current = node.online && reading.isSuccess && reading.fetchStatus === 'idle' &&
    reading.isFetchedAfterMount ? reading.data : undefined
  const checks = useMemo(() => {
    const quota = record(current?.quota) ? current.quota : undefined
    return {
      low: conditions(quota?.low), expired: conditions(quota?.expired), jobs: conditions(current?.jobs),
    }
  }, [current])
  // Offline is a property of the hub's own connection. Do not attempt to
  // contact an offline node, or turn missing observations into a recovery.
  const offline = useMemo(() => new Map([[node.id, !node.online]]), [node.id, node.online])
  useAlerts(id, 'quota', checks.low, reading.dataUpdatedAt, prefs)
  useAlerts(id, 'auth', checks.expired, reading.dataUpdatedAt, prefs)
  useAlerts(id, 'jobs', checks.jobs, reading.dataUpdatedAt, prefs)
  useAlerts(id, 'nodes', offline, at, prefs)
  return null
}

export function TargetAlerts(props: { api: Api; node: Host; id: string; at: number }) {
  const { prefs, access, error, blocked } = usePreferences(props.id)
  if (blocked || error || access !== 'granted' ||
      !Object.keys(topics).some(key => prefs[key as keyof typeof topics])) return null
  return <Monitor {...props} prefs={prefs} />
}
