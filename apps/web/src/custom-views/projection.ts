import { record, type Host } from '../contracts'

// Only this representation can reach the scriptless renderer. All indexes
// start at zero, assigned for this snapshot only.
export type Connection = 'active' | 'expiring' | 'expired'
export type Device = 'online' | 'offline' | 'unknown'
export interface Graph {
  accounts: number[]
  devices: Device[]
  links: { account: number; device: number; state: Connection }[]
}

const validId = (id: unknown): id is string =>
  typeof id === 'string' && /^[a-zA-Z0-9._-]{1,128}$/.test(id)
const positive = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n > 0
const MAX_COLUMN = 32
const MAX_LINKS = 96
const WEEK = 7 * 86400

// Reject incomplete, oversized or inconsistent sources instead of silently
// drawing only a subset of an authorization graph.
export function project(data: unknown, peers: Host[], updated: number, snapshotUpdated: number | undefined) {
  if (!record(data) || data.providers_available !== true || !positive(data.at) ||
      !positive(updated) || !positive(snapshotUpdated) || !Array.isArray(data.accounts) ||
      !data.accounts.length || data.accounts.length > MAX_COLUMN) return
  if (Math.abs(updated - data.at * 1000) > 45_000) return
  // Account data, the registry and online status refresh independently. A fresh
  // assignment read cannot renew an old permission snapshot (or vice versa).
  let deadline = Math.min(updated, snapshotUpdated, data.at * 1000) + 45_000
  const graph: Graph = { accounts: [], devices: [], links: [] }
  const accounts = new Set<string>()
  const providers = new Set<string>()
  const devices = new Map<string, number>()
  const online = new Map<string, boolean>()
  const identities: unknown[] = []
  for (const node of peers) {
    if (node.role !== 'node') continue
    if (!validId(node.id) || online.has(node.id) || typeof node.online !== 'boolean') return
    online.set(node.id, node.online)
  }
  let paths = 0
  let slots = 0
  for (const row of data.accounts) {
    if (!record(row) || !validId(row.account_id) || accounts.has(row.account_id) ||
        !positive(row.revision) || !Array.isArray(row.providers) || !Array.isArray(row.nodes) ||
        typeof row.can_grant !== 'boolean' || row.can_revoke !== (row.nodes.length > 0)) return
    const count = Math.max(row.providers.length, 1)
    slots += count
    paths += row.nodes.length * count
    if (slots > MAX_COLUMN || paths > MAX_LINKS) return
    const account = graph.accounts.length
    graph.accounts.push(row.providers.length)
    accounts.add(row.account_id)
    identities.push([row.account_id, row.revision, row.can_grant, row.can_revoke])
    for (const provider of row.providers) {
      if (!record(provider) || !validId(provider.id) || providers.has(provider.id) ||
          !positive(provider.revision)) return
      providers.add(provider.id)
      identities.push([provider.id, provider.revision])
    }
    const granted = new Set<string>()
    for (const item of row.nodes) {
      if (!record(item) || !validId(item.id) || granted.has(item.id)) return
      granted.add(item.id)
      const { status, expires_at: expires } = item
      if (status !== 'active' && status !== 'expiring' && status !== 'expired') return
      if (expires != null && !positive(expires)) return
      if (status === 'expiring' && expires == null) return
      if (status === 'expired' && (expires == null || expires > data.at)) return
      if (status !== 'expired' && expires != null) {
        const left = expires - data.at
        if (left <= 0 || (left <= WEEK) !== (status === 'expiring')) return
        // Close at a displayed status transition. Account for server times
        // being rounded down to seconds, including when the tab was hidden.
        const transition = status === 'expiring' ? left : left - WEEK
        deadline = Math.min(deadline, (data.at + transition) * 1000, updated + (transition - 1) * 1000)
      }
      if (!devices.has(item.id)) {
        if (devices.size >= MAX_COLUMN) return
        devices.set(item.id, graph.devices.length)
        graph.devices.push(!online.has(item.id) ? 'unknown' : online.get(item.id) ? 'online' : 'offline')
      }
      const device = devices.get(item.id)!
      identities.push([item.id, expires, status, graph.devices[device]])
      graph.links.push({ account, device, state: status })
    }
  }
  if (!providers.size || !graph.links.some((l) => graph.accounts[l.account] > 0)) return
  // Used only by React to unmount a previous approval, even for a replacement
  // that would produce the same graph. The renderer never sees these fields.
  return { graph, deadline, stamp: JSON.stringify(identities) }
}
