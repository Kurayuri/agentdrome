import type { Attribution, Quote } from '../Metering'
import { time } from '../ui'

interface Counts {
  requests: number
  input: number
  output: number
  cache_read: number
  cache_write: number
  cost_usd?: Intl.StringNumericLiteral
}
interface Totals extends Counts {
  recorded_usd: Intl.StringNumericLiteral
  estimated_usd: Intl.StringNumericLiteral
  unknown_requests: number
  unknown_token_requests?: number
}
export interface Summary extends Totals {
  prompt_model_groups?: number
  mapped_accounts?: (Totals & { alias: string })[]
  groups: (Totals & { app: string; node: string; model: string })[]
}
export interface Detail extends Counts {
  account_alias?: string
  metadata_v2?: Attribution
  quote_v2?: Quote
  revision?: number
  id: string
  app: string
  at: number
  node: string
  source: string
  model: string
  request_model?: string
  pricing_model?: string
  provider: string
  cost_kind: string
  tier?: string
  tier_source?: string
  effort?: string
  end?: number
  success_count?: number
  avg_latency_ms?: string
  latency_ms?: number
  first_token_ms?: number
  status_code?: number
}
const usd = new Intl.NumberFormat('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 6 })

export function money(value?: Intl.StringNumericLiteral) {
  if (!value) return '—'
  const n = Number(value)
  if (!Number.isFinite(n)) return '—'
  if (n > 0 && n < 0.000001) return '< $0.000001'
  // Format the original decimal so binary floating point cannot round it twice.
  return '$' + usd.format(value)
}

export function ledgerTime(at: number) {
  const date = new Date(at * 1000)
  return at && date.getFullYear() === new Date().getFullYear()
    ? time(at)
    : date.toLocaleString('zh-CN', { hour12: false })
}
