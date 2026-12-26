import type { Provider } from '../Accounts'
import { record } from '../contracts'
import { parseFilters, sameFilters, type Filter } from './filterPlan'

type PluginRef = { id: string; version: string; digest: string | null }
export type Route = {
  app: string
  adapter: PluginRef
  filters?: Filter[]
  provider_id: string
  provider_revision: number
  account_id: string
  account_revision: number
  name: string
  protocol: string
  model: string
  base_url: string
}
type Routing = {
  selector: PluginRef
  weight: number
  alternatives: { weight: number; route: Route }[]
  allow_retry: boolean
}
export type Evidence = {
  provider_id: string
  provider_revision: number
  health: 'healthy' | 'unknown' | 'unhealthy'
  failures: number
  last_failure_at: number | null
  blocked_until: number | null
  quota_percent: number | null
  quota_at: number | null
}
export type Status = {
  app: string
  enabled: boolean
  ready: boolean
  route: (Route & { routing?: Routing | null; generation?: string }) | null
  candidates?: Evidence[]
  available_filters?: Filter[]
  message: string
}

export const limit = 7
export const validWeight = (weight: number) => Number.isInteger(weight) && weight >= 1 && weight <= 1000

function validPlugin(plugin: PluginRef) {
  return (
    !!plugin &&
    typeof plugin.id === 'string' &&
    !!plugin.id &&
    typeof plugin.version === 'string' &&
    !!plugin.version &&
    (plugin.digest == null || typeof plugin.digest === 'string')
  )
}

function validRoute(route: Route, app: string) {
  return (
    !!route &&
    route.app === app &&
    validPlugin(route.adapter) &&
    [route.provider_id, route.account_id, route.protocol, route.model, route.name, route.base_url].every(
      (s) => typeof s === 'string' && s.length > 0,
    ) &&
    [route.provider_revision, route.account_revision].every((n) => Number.isSafeInteger(n) && n > 0)
  )
}

// Never re-save an unrecognized or partially readable routing tree as a single route.
export function validStatus(status: Status, app: string) {
  const { route, ready, enabled } = status
  if (
    status.app !== app ||
    typeof ready !== 'boolean' ||
    typeof enabled !== 'boolean' ||
    enabled !== !!route ||
    (status.message != null && typeof status.message !== 'string')
  )
    return false
  if (!route) return !ready
  if (!validRoute(route, app)) return false
  const routing = route.routing
  if (routing == null) return true
  const { selector, weight, alternatives, allow_retry } = routing
  if (
    !validPlugin(selector) ||
    !validWeight(weight) ||
    typeof allow_retry !== 'boolean' ||
    !Array.isArray(alternatives) ||
    !alternatives.length ||
    alternatives.length > limit
  )
    return false
  const seen = new Set([route.provider_id])
  for (const entry of alternatives) {
    if (
      !entry ||
      !validWeight(entry.weight) ||
      !validRoute(entry.route, app) ||
      entry.route.protocol !== route.protocol ||
      entry.route.model !== route.model ||
      entry.route.adapter.id !== route.adapter.id ||
      entry.route.adapter.version !== route.adapter.version ||
      entry.route.adapter.digest !== route.adapter.digest ||
      ('routing' in entry.route && entry.route.routing != null) ||
      seen.has(entry.route.provider_id)
    )
      return false
    seen.add(entry.route.provider_id)
  }
  return true
}

export function pinned(route: Status['route']) {
  if (!route) return []
  return [{ route, weight: route.routing?.weight ?? 1 }, ...(route.routing?.alternatives ?? [])]
}

// A candidate carrying a different chain cannot be represented as one authorization.
export function pinnedFilters(route: Status['route']) {
  const items = parseFilters(route?.filters)
  if (!items) return null
  for (const entry of route?.routing?.alternatives ?? []) {
    const other = parseFilters(entry.route.filters)
    if (!other || !sameFilters(items, other)) return null
  }
  return items
}

export type Row = { provider_id: string; weight: string }
export const emptyRow = (): Row => ({ provider_id: '', weight: '1' })
export function initialRows(route: Status['route']): Row[] {
  return route
    ? pinned(route).map(({ route, weight }) => ({
        provider_id: route.provider_id,
        weight: String(weight),
      }))
    : [emptyRow()]
}

export function compatible(primary: Provider | undefined, item: Provider) {
  return !!primary && primary.protocol === item.protocol && primary.model === item.model
}

// Reading status never runs a probe. Use evidence only for the exact provider revision,
// including in the unsaved draft. An old or unknown quota is neutral, even if it was zero.
export function evidence(status: Status, id: string, revision: number, now: number) {
  const matches = Array.isArray(status.candidates)
    ? status.candidates.filter((c) => c?.provider_id === id && c.provider_revision === revision)
    : []
  const c = matches[0]
  if (
    matches.length !== 1 ||
    !['healthy', 'unknown', 'unhealthy'].includes(c.health) ||
    !Number.isSafeInteger(c.failures) ||
    c.failures < 0
  )
    return
  const at = (n: number | null) => n != null && Number.isSafeInteger(n) && n >= 0 && n <= now
  const percent = c.quota_percent
  const fresh =
    at(c.quota_at) &&
    c.quota_at != null &&
    now - c.quota_at <= 300 &&
    typeof percent === 'number' &&
    percent >= 0 &&
    percent <= 100
  return {
    health: c.health,
    failures: c.failures,
    last_failure_at: at(c.last_failure_at) ? c.last_failure_at : null,
    quota_percent: fresh ? percent : null,
    quota_at: fresh ? c.quota_at : null,
    blocked_until: Number.isSafeInteger(c.blocked_until) ? c.blocked_until : null,
  }
}

export const policies = { fixed: '固定供应商', ordered: '健康顺序与熔断', weighted: '权重、额度与会话粘性' }
export function policyName(policy: unknown) {
  return typeof policy === 'string' && Object.hasOwn(policies, policy)
    ? policies[policy as keyof typeof policies]
    : '其他策略'
}

const reasons: Record<string, string> = {
  fixed: '指定的主供应商',
  healthy_order: '按健康顺序选择',
  unknown_health: '健康状态未知，按顺序选择',
  session_weight: '按会话和权重选择',
  request_weight: '按请求和有效权重选择',
  effective_weight: '按有效权重排序',
  half_open: '熔断冷却后试探',
  circuit_open: '熔断中',
  unhealthy: '健康检查异常',
  quota_exhausted: '额度已用尽',
  not_fixed: '非主供应商',
  already_attempted: '已经尝试',
  model_mismatch: '模型不匹配',
  protocol_mismatch: '协议不匹配',
  no_eligible_route: '无可用候选',
  outcome_unknown: '结果未知',
  stream_started: '流式响应已开始',
  possibly_billed: '可能已计费',
  cancelled: '请求已取消',
  retry_disabled: '未允许重试',
  fixed_no_retry: '固定策略不重试',
}
export function reasonName(reason: unknown) {
  return typeof reason === 'string' && Object.hasOwn(reasons, reason) ? reasons[reason] : '无可用说明'
}

export type Choice = { provider: Provider; weight: number }
export function comparisonInput(status: Status, choices: Choice[], retry: boolean, session: boolean) {
  const now = Math.floor(Date.now() / 1000)
  const { id: fixed, model, protocol } = choices[0].provider
  return {
    version: 1,
    protocol,
    model,
    fixed,
    now,
    allow_retry: retry,
    ...(session ? { session_hash: '0'.repeat(64) } : {}),
    authorized: choices.map(({ provider: p }) => ({ id: p.id, revision: p.revision })),
    candidates: choices.map(({ provider: p, weight }) => {
      const c = evidence(status, p.id, p.revision, now)
      return {
        id: p.id,
        revision: p.revision,
        model,
        protocol,
        weight,
        health: c?.health ?? 'unknown',
        failures: c?.failures ?? 0,
        last_failure_at: c?.last_failure_at ?? null,
        quota_percent: c?.quota_percent ?? null,
      }
    }),
  }
}

// Render local directory labels only. Reject stale, unknown or repeated server choices.
export function comparisonRows(data: unknown, choices: Choice[]) {
  const invalid = () => {
    throw new Error('无法核对离线比较结果')
  }
  const keys = Object.keys(policies)
  if (
    !record(data) ||
    data.version !== 1 ||
    data.network !== false ||
    !Array.isArray(data.policies) ||
    data.policies.length !== keys.length
  )
    return invalid()
  return data.policies.map((plan, index) => {
    if (
      !record(plan) ||
      plan.policy !== keys[index] ||
      plan.version !== 1 ||
      !Array.isArray(plan.candidates) ||
      !Array.isArray(plan.excluded) ||
      plan.decision !== (plan.candidates.length ? 'send' : 'stop')
    )
      return invalid()
    const remaining = new Set(choices.map(({ provider }) => provider))
    function row(item: unknown) {
      if (!record(item)) return invalid()
      const p = choices.find(
        ({ provider }) => provider.id === item.id && provider.revision === item.revision,
      )?.provider
      if (!p || !remaining.delete(p)) return invalid()
      return { name: p.name, reason: reasonName(item.reason) }
    }
    const ranked = plan.candidates.map(row)
    const excluded = plan.excluded.map(row)
    if (remaining.size) return invalid()
    return { policy: policyName(plan.policy), reason: reasonName(plan.reason), ranked, excluded }
  })
}
