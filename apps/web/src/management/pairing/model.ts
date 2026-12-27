import { record } from '../../contracts'

export interface PeerIdentity {
  id: string
  name: string
  fingerprint: string
}

interface Connection extends PeerIdentity {
  online: boolean
  last_seen: number
}

export interface Invitation {
  id: string
  state: 'issued' | 'pending' | 'approved' | 'cancelled' | 'expired' | 'completed' | 'failed'
  expires_at: number
  peer?: PeerIdentity | null
  scopes: string[]
}

export interface PairingView {
  identity: PeerIdentity
  endpoint: string | null
  peers: Connection[]
  invitations: Invitation[]
  joining?: Invitation | null
}

export interface DelegationView {
  permissions: string[]
  grant: { revision: number; destination: string | null; scopes: string[] }
  hub: string | null
  active: boolean
}

export interface Issue {
  id: string
  code: string
  expires_at: number
}

export const validId = (value: unknown): value is string =>
  typeof value === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(value)

function identity(value: unknown): value is PeerIdentity {
  return record(value) && validId(value.id) && typeof value.name === 'string' &&
    typeof value.fingerprint === 'string' && /^[0-9a-f]{64}$/.test(value.fingerprint)
}

function scope(value: unknown): value is string {
  if (typeof value !== 'string') return false
  const parts = value.split(':')
  return (parts.length === 1 || parts.length === 3) && parts.every(validId)
}

function scopes(value: unknown): value is string[] {
  return Array.isArray(value) && value.length <= 128 && value.every(scope) && new Set(value).size === value.length
}

function invitation(value: unknown): value is Invitation {
  return record(value) && validId(value.id) && typeof value.state === 'string' &&
    ['issued', 'pending', 'approved', 'cancelled', 'expired', 'completed', 'failed'].includes(value.state) &&
    Number.isSafeInteger(value.expires_at) && (value.peer == null || identity(value.peer)) && scopes(value.scopes)
}

export function pairing(value: unknown, node: string): value is PairingView {
  return record(value) && identity(value.identity) && value.identity.id === node &&
    (value.endpoint === null || typeof value.endpoint === 'string') &&
    Array.isArray(value.peers) && value.peers.every(peer => record(peer) &&
      typeof peer.online === 'boolean' && Number.isSafeInteger(peer.last_seen) && identity(peer)) &&
    Array.isArray(value.invitations) && value.invitations.every(invitation) &&
    (value.joining == null || invitation(value.joining))
}

export function delegation(value: unknown): value is DelegationView {
  return record(value) && Array.isArray(value.permissions) && value.permissions.every(validId) &&
    record(value.grant) && Number.isSafeInteger(value.grant.revision) &&
    (value.grant.destination === null || typeof value.grant.destination === 'string') &&
    scopes(value.grant.scopes) && (value.hub === null || typeof value.hub === 'string') &&
    typeof value.active === 'boolean'
}

export function issued(value: unknown): value is Issue {
  return record(value) && validId(value.id) && typeof value.code === 'string' &&
    !!value.code && Number.isSafeInteger(value.expires_at)
}

export function active(invite: Invitation, now: number) {
  return ['issued', 'pending', 'approved'].includes(invite.state) && invite.expires_at > now
}

// The draft never inherits grants for another hub, even when it reuses the
// previous name, endpoint or node ID with a different certificate.
export function currentScopes(view: DelegationView) {
  return view.active && view.hub && view.grant.destination === view.hub ? view.grant.scopes : []
}

export function sameScopes(left: string[], right: string[]) {
  return left.length === right.length && left.every(item => right.includes(item))
}
