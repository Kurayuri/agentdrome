import { findAction, type Action, type Fields } from './contracts'

export type Metric = {
  key?: string
  label: string
  percent?: number | null
  total?: number | null
  used?: number | null
  remaining?: number | null
  unit?: string | null
  reset_at?: number | null
}

export interface TargetRef {
  id: string
  revision: string
  account_ref?: string
  provider_ref?: string
  pool_ref?: string
  plan?: string
}

export interface QuotaTarget extends TargetRef {
  account_revision?: number
  node: string
  app: string
  kind: 'native' | 'balance'
  capability: string
  available: boolean
  status: string
  login_status: string
  custody: string
  provider_name?: string
  account_name?: string
}

export interface Observation {
  id: string
  app: string
  node: string
  provider: string
  status: string
  at: number
  metrics: Metric[]
  target_v2?: TargetRef
}

export interface Sample extends Omit<Observation, 'id'> {
  target_v2: TargetRef
  last_success_at?: number
}

export type QuotaReport = {
  items: Sample[]
  total: number
  has_more: boolean
  pools: number
  measured_pools: number
  balances: { key: string; unit: string; reset_at?: number; pools: number; remaining: number }[]
}

export type Filters = Partial<Record<'provider' | 'account_ref' | 'target_id' | 'status', string>>

// Account IDs identify an account only within the issuing node and app. V1
// history plugins do not accept target filters. Keep sending their old inputs.
export function quotaInput(actions: Action[], id: string, filter: Filters, source: string): Fields {
  const fields = findAction(actions, id)?.capability.input_schema.properties
  const supported = Object.entries(filter).filter(([name, value]) => fields?.[name] && value)
  const input: Fields = Object.fromEntries(supported)
  if (input.account_ref) input.node = source
  return input
}

export function binding(node: string, app: string, target: TargetRef) {
  return JSON.stringify([node, app, target.id, target.revision])
}

export function targetName(target: QuotaTarget) {
  if (target.id === 'native:current') return '当前原生登录'
  return target.provider_name || target.account_name || target.id
}

export function amount(value: number) {
  return value.toLocaleString('zh-CN', { maximumSignificantDigits: 12 })
}

export const unit = (name?: string | null) => (name === 'requests' ? '次' : name)
