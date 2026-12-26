import type { Fields } from '../contracts'

export interface Totals {
  requests: number
  input: number
  output: number
  cache_read: number
  cache_write: number
  cost_usd: string
  recorded_usd: string
  estimated_usd: string
  unknown_requests: number
  unknown_token_requests: number
}

interface Duration {
  samples: number
  average: number | null
  coverage: number | null
}
export interface Performance {
  prompt_model_groups?: number
  requests: number
  known_status: number
  failed: number
  failure_rate: number | null
  status_coverage: number | null
  latency_ms: Duration
  first_token_ms: Duration
  interval_ms: Duration
}
interface Stats {
  total: Totals
  details: Totals
  daily: Totals
  performance: Performance
}
export interface Bucket extends Stats {
  from: number
  to: number
}
export interface Member {
  label: string
  filter: Fields | null
}
export interface Group extends Stats, Member {
  members?: Member[]
  member_count?: number
}
export interface Report extends Stats {
  unbucketed: Totals
  hidden_count?: number
  hidden_total?: Totals
  trend: Bucket[]
  groups: Group[]
  group_count: number
  has_more: boolean
}

const decimal = new Intl.NumberFormat('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 9 })
export function usd(value: unknown) {
  if (
    (typeof value !== 'number' && typeof value !== 'string') ||
    value === '' ||
    !Number.isFinite(Number(value))
  )
    return '—'
  if (Number(value) > 0 && Number(value) < 1e-9) return '< $0.000000001'
  return '$' + decimal.format(value as Intl.StringNumericLiteral)
}

// The ledger sums priced rows only. An empty sum and a known zero have the same decimal.
type Charges = Pick<Totals, 'requests' | 'unknown_requests'>
export const hasPrice = (data: Charges) => data.unknown_requests < data.requests
export const knownAmount = (data: Totals) => (hasPrice(data) ? data.cost_usd : undefined)
const missingPrice = (data: Charges) => (data.requests ? '未计价' : '—')
export const knownCost = (data: Totals) => (hasPrice(data) ? usd(data.cost_usd) : missingPrice(data))

export function costSummary(data: Charges, formatted: string) {
  if (!hasPrice(data)) return missingPrice(data)
  return data.unknown_requests
    ? formatted + ' · ' + data.unknown_requests.toLocaleString('zh-CN') + ' 次费用未知'
    : formatted
}

export const measured = (total: Totals) => !total.requests || total.unknown_token_requests !== total.requests

export function percent(value: number | null) {
  return value == null ? '—' : (value * 100).toLocaleString('zh-CN', { maximumFractionDigits: 2 }) + '%'
}

export const tokens = (x: Totals) => x.input + x.output + x.cache_read + x.cache_write
export function hitRate(x: Totals) {
  const denominator = x.input + x.cache_read + x.cache_write
  return denominator ? x.cache_read / denominator : null
}
