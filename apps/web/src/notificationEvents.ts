import { record, type Host } from './contracts'
import type { Metric, Sample } from './quota'

export const topics = {
  low: '低额度',
  expired: '授权过期',
  collection: '采集失败',
  offline: '节点离线',
}
export type Topic = keyof typeof topics
export type Source = 'quota' | 'auth' | 'grants' | 'jobs' | 'nodes'
export const category: Record<Source, Topic> = {
  quota: 'low',
  auth: 'expired',
  grants: 'expired',
  jobs: 'collection',
  nodes: 'offline',
}

// True is a current problem, false is a recovery. Missing or ambiguous
// evidence must not clear an existing alert and cause repeated deliveries.
export type Conditions = Map<string, boolean | null>

function remaining(metric: Metric, now: number) {
  if (
    !record(metric) ||
    (metric.reset_at != null && (!Number.isSafeInteger(metric.reset_at) || metric.reset_at <= now))
  )
    return
  let left: number
  if (typeof metric.percent === 'number') left = 100 - metric.percent
  else if (typeof metric.total === 'number' && metric.total > 0 && Number.isFinite(metric.total)) {
    if (typeof metric.remaining === 'number') left = (100 * metric.remaining) / metric.total
    else if (typeof metric.used === 'number') left = 100 - (100 * metric.used) / metric.total
    else return
  } else return
  if (left >= 0 && left <= 100) return left
}

export function quotaConditions(samples: Sample[], node: string, threshold: number, now: number) {
  const pools = new Map<string, { at: number; sample?: Sample }>()
  const expired: Conditions = new Map()
  for (const row of samples) {
    if (
      !record(row) ||
      row.node !== node ||
      !row.app ||
      !row.target_v2?.id ||
      !row.target_v2.revision ||
      !Number.isSafeInteger(row.at)
    )
      continue
    const target = row.target_v2
    // Sharing a pool does not imply sharing a login or its authorization.
    const id = JSON.stringify([row.app, ['target', target.id, target.revision]])
    const fresh = row.at <= now && row.at >= now - 3600
    const ok = fresh && row.status === 'ok' && row.at === row.last_success_at
    expired.set(id, fresh && row.status === 'auth_expired' ? true : ok ? false : null)

    // A failed target may carry a previous success. Its timestamp can
    // supersede older pool evidence, but its metrics cannot trigger an alert.
    const pool = target.pool_ref ? JSON.stringify([row.app, ['pool', target.pool_ref]]) : id
    const at = row.last_success_at ?? -Infinity
    const previous = pools.get(pool)
    if (!previous || at > previous.at || (at === previous.at && ok && !previous.sample))
      pools.set(pool, { at, sample: ok ? row : undefined })
  }
  const low: Conditions = new Map()
  for (const [id, { sample }] of pools) {
    const levels = Array.isArray(sample?.metrics) ? sample.metrics.map((m) => remaining(m, now)) : []
    low.set(
      id,
      levels.some((n) => n !== undefined && n <= threshold)
        ? true
        : levels.length && levels.every((n) => n !== undefined)
          ? false
          : null,
    )
  }
  return { low, expired }
}

export function grantConditions(data: unknown) {
  if (!record(data) || !Array.isArray(data.accounts)) return
  const conditions: Conditions = new Map()
  for (const account of data.accounts) {
    if (!record(account) || !account.account_id || !Array.isArray(account.nodes)) return
    for (const grant of account.nodes) {
      if (!record(grant) || !grant.id) return
      const id = JSON.stringify([account.account_id, grant.id, grant.expires_at])
      conditions.set(
        id,
        grant.status === 'expired'
          ? true
          : ['active', 'expiring'].includes(String(grant.status))
            ? false
            : null,
      )
    }
  }
  return conditions
}

export function jobConditions(data: unknown) {
  if (!record(data) || !Array.isArray(data.latest)) return
  const conditions: Conditions = new Map()
  for (const row of data.latest) {
    if (!record(row) || !row.app || !['usage', 'quota'].includes(String(row.lane))) return
    const id = JSON.stringify([row.app, row.lane, row.last_success])
    // Cancelled jobs stopped before an external call. Like a running job
    // they cannot establish either a new failure or recovery from an old one.
    switch (row.status) {
      case 'failed':
      case 'partial':
        conditions.set(id, true)
        break
      case 'ok':
        conditions.set(id, false)
        break
      case 'cancelled':
      case 'running':
      default:
        conditions.set(id, null)
    }
  }
  return conditions
}

export function peerConditions(hosts: Host[], local: string) {
  const conditions: Conditions = new Map()
  for (const peer of hosts) {
    if (peer.id && peer.id !== local)
      conditions.set(peer.id, typeof peer.online === 'boolean' ? !peer.online : null)
  }
  return conditions
}
