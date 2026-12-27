import { amount, units } from '../money'
import { day, stamp } from '../analysis/dates'
import { findAction, record, type Action, type Fields } from '../contracts'

export const maintenanceId = 'telemetry.maintain'

export function maintenanceAction(actions: Action[]) {
  const action = findAction(actions, maintenanceId)
  return action?.capability.effect === 'write' && action.capability.visibility === 'local'
    ? action
    : undefined
}

export type Scope = {
  mode: 'purge' | 'compact'
  node: string
  app: string
  channel: 'sessions' | 'gateway'
  from: number
  to: number
  retain_days: number
}

export function cutoff(days: number, now = Date.now()) {
  return (Math.floor(now / 1000 / day) - days) * day
}

export function maintenanceInput(data: FormData, now = Date.now()): Scope {
  const value = (key: string) => String(data.get(key) ?? '').trim()
  const mode = value('mode')
  const node = value('node')
  const app = value('app')
  const channel = value('channel')
  if (mode !== 'purge' && mode !== 'compact') throw Error('请选择压缩或清理。')
  if (!node || !app || (channel !== 'sessions' && channel !== 'gateway'))
    throw Error('请指定一个来源节点、应用和渠道。')
  const retain_days = Number(value('retain_days'))
  if (!Number.isInteger(retain_days) || retain_days < 1 || retain_days > 36500)
    throw Error('保留天数须为 1 至 36500 的整数。')
  const midnight = (key: string) => {
    const text = value(key)
    const at = Date.parse(text + 'T00:00:00Z') / 1000
    if (!(at >= 0) || stamp(at, 0, true) !== text) throw Error('请填写有效的 UTC 日期。')
    return at
  }
  const from = midnight('from')
  const to = midnight('to')
  if (to <= from || to - from > 366 * day) throw Error('请选 1 至 366 个完整的 UTC 日，截止日不含在内。')
  if (to > cutoff(retain_days, now)) throw Error('日期范围进入了保留期，请提前截止日。')
  return { mode, node, app, channel, from, to, retain_days }
}

export const metrics = {
  requests: '请求数',
  input: '输入 Token',
  output: '输出 Token',
  cache_read: '缓存读取',
  cache_write: '缓存写入',
  recorded_usd: '已记账（美元）',
  estimated_usd: '估算（美元）',
  cost_usd: '合计（美元）',
  unknown_requests: '费用未知请求',
  unknown_token_requests: '用量未知请求',
}

type Metric = keyof typeof metrics
type Totals = { [K in Metric]: K extends `${string}_usd` ? string : number }
export type Impact = Scope & {
  safe: boolean
  verified: boolean
  reason: string
  details: number
  days: number
  observations: number
  rollups: number
  before: Totals
  after: Totals
  receipt: string
  ledger_snapshot: string
}

export const metricKeys = Object.keys(metrics) as Metric[]
const count = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0

function totals(value: unknown): value is Totals {
  if (!record(value)) return false
  if (!metricKeys.every((k) => (k.endsWith('_usd') ? amount(value[k]) : count(value[k])))) return false
  const t = value as Totals
  return (
    t.unknown_token_requests <= t.unknown_requests &&
    t.unknown_requests <= t.requests &&
    units(t.cost_usd) === units(t.recorded_usd) + units(t.estimated_usd)
  )
}

function consistent(r: Fields, scope: Scope): r is Impact {
  return (
    Object.entries(scope).every(([key, value]) => r[key] === value) &&
    typeof r.safe === 'boolean' &&
    typeof r.reason === 'string' &&
    r.safe === (r.reason === '') &&
    typeof r.verified === 'boolean' &&
    count(r.details) &&
    count(r.days) &&
    count(r.observations) &&
    count(r.rollups) &&
    totals(r.before) &&
    totals(r.after) &&
    typeof r.receipt === 'string' &&
    /^[a-f0-9]{64}$/.test(r.receipt) &&
    typeof r.ledger_snapshot === 'string' &&
    /^[a-f0-9]{32}$/.test(r.ledger_snapshot)
  )
}

// The management host verifies approval and replay against the selected
// source. A remote console still checks the fields before rendering them.
export function managedImpact(value: Fields, action: string): value is Impact {
  const { mode, node, app, channel, from, to, retain_days } = value
  if ((mode !== 'compact' && mode !== 'purge') || action !== 'ledger.' + mode ||
    typeof node !== 'string' || !node || typeof app !== 'string' || !app ||
    (channel !== 'sessions' && channel !== 'gateway') ||
    !count(from) || !count(to) || to <= from || from % day || to % day ||
    !count(retain_days) || retain_days < 1 || retain_days > 36500 || to - from > 366 * day)
    return false
  return consistent(value, { mode, node, app, channel, from, to, retain_days }) &&
    (!value.verified || value.safe)
}

// A confirmation must echo exactly the scope and impact the operator saw.
// Only the transactional verification flag changes after commit.
export function validImpact(value: unknown, scope: Scope, preview?: Impact): value is Impact {
  if (!record(value) || !consistent(value, scope) || value.verified !== !!preview) return false
  if (!value.safe) return !preview
  if (
    preview &&
    (!preview.safe ||
      preview.receipt !== value.receipt ||
      preview.ledger_snapshot !== value.ledger_snapshot ||
      preview.details !== value.details ||
      preview.days !== value.days ||
      preview.observations !== value.observations ||
      preview.rollups !== value.rollups ||
      !metricKeys.every((k) => preview.before[k] === value.before[k] && preview.after[k] === value.after[k]))
  )
    return false
  if (scope.mode === 'compact')
    return (
      value.rollups > 0 &&
      value.rollups < value.details &&
      metricKeys.every((k) => value.before[k] === value.after[k])
    )
  return (
    value.details + value.days > 0 &&
    value.rollups === 0 &&
    metricKeys.every((k) => value.after[k] === 0 || value.after[k] === '0')
  )
}
