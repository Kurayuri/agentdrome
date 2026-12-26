import { findAction, record, type Fields } from '../../contracts'
import type { Dashboard } from '../../dashboard'
import { amount, units as usdUnits } from '../../money'

const policies = ['fixed', 'ordered', 'adaptive'] as const
type Policy = (typeof policies)[number]
export type Client = 'codex' | 'agy'

export function available(ctx: Dashboard, app: Client) {
  const { snapshot, local, actions } = ctx
  if (!snapshot.node.online || snapshot.node.id !== local.id || !snapshot.supports_expected_plugin) return
  const action = findAction(actions, 'simulation.compare', app)
  const trusted = snapshot.plugins.some(
    (p) =>
      p.builtin &&
      p.enabled &&
      p.status === 'ready' &&
      p.manifest.id === 'simulation' &&
      p.manifest.requires?.length === 0 &&
      p.manifest.permissions?.length === 0,
  )
  if (
    trusted &&
    action?.plugin === 'simulation' &&
    action.app === app &&
    action.capability.visibility === 'local' &&
    action.capability.effect === 'read'
  )
    return action
}

export function sample(app: Client, remaining = 125, count = 2, priced = false) {
  const protocol = app === 'agy' ? 'gemini' : 'chat'
  const base = { protocol, model: 'demo', health: 'healthy', intents: ['general'] }
  return {
    version: 1,
    fixed: 1,
    pools: [{ id: 1, since: 0, spent: 0, remaining, reset_at: 900 }],
    candidates: [
      { ...base, id: 1, health: 'unhealthy', rates: { input: '3', output: '4' } },
      { ...base, id: 2, rates: { input: '1', output: '2' } },
      {
        ...base,
        id: 3,
        model: 'code-model',
        intents: ['code'],
        pool_id: 1,
        ...(priced ? { rates: { input: '2', output: '3' } } : {}),
      },
    ],
    requests: Array.from({ length: count }, (_, i) => ({
      at: 100 + i,
      protocol,
      model: 'demo',
      alternatives: ['code-model'],
      intent: 'code',
      input: 100,
      output: 25,
    })),
  }
}

function count(value: unknown, max = Number.MAX_SAFE_INTEGER, min = 0): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < min || value > max)
    throw new Error('请核对合成样本中的编号、时间和数量。')
  return value
}

function fields(value: unknown, allowed: string): Fields {
  const keys = allowed.split(' ')
  if (!record(value) || Object.keys(value).some((k) => !keys.includes(k)))
    throw new Error('出现未声明字段。请只输入合成路由参数。')
  return value
}

function list(value: unknown, min: number, max: number): unknown[] {
  if (!Array.isArray(value) || value.length < min || value.length > max)
    throw new Error('最多 8 个候选、8 个池和 128 个请求。')
  return value
}

function label(value: unknown) {
  if (
    typeof value !== 'string' ||
    !/^[a-zA-Z0-9_./:-]{1,160}$/.test(value) ||
    /^(sk-|ghp_|github_pat_|https?:)/i.test(value)
  )
    throw new Error('请使用不含地址或凭据的合成模型和意图名称。')
  return value
}

function money(value: unknown): string {
  if (!amount(value)) throw new Error('金额必须是非负十进制字符串。')
  return value
}

const units = 'input output cache_read cache_write'
export function batch(value: unknown) {
  const input = fields(value, 'version fixed candidates requests pools')
  if (input.version !== 1) throw new Error('请使用版本 1 的样本。')
  count(input.fixed, 8, 1)
  const ids = new Set<number>()
  for (const pool of list(input.pools ?? [], 0, 8)) {
    const row = fields(pool, 'id since spent remaining reset_at')
    const id = count(row.id, 8, 1)
    if (ids.has(id)) throw new Error('额度池编号不能重复。')
    ids.add(id)
    count(row.spent, 1e12)
    count(row.remaining, 1e12)
    count(row.reset_at, 253402300799, count(row.since) + 1)
  }
  const candidates = list(input.candidates, 1, 8).map((raw) => {
    const row = fields(raw, 'id model protocol intents health failures last_failure_at pool_id rates')
    for (const key of ['failures', 'last_failure_at']) if (row[key] != null) count(row[key])
    if (row.pool_id != null && !ids.has(count(row.pool_id))) throw new Error('请先声明候选使用的额度池。')
    if (row.health !== undefined) label(row.health)
    list(row.intents, 1, 4).forEach(label)
    if (row.rates != null)
      Object.values(fields(row.rates, units)).forEach((v) => {
        if (v != null && (typeof v !== 'string' || !/^\d{1,7}(\.\d{1,12})?$/.test(v)))
          throw new Error('单价须为十进制字符串，最多 7 位整数和 12 位小数。')
      })
    return { id: count(row.id, 8, 1), model: label(row.model), protocol: label(row.protocol) }
  })
  if (
    new Set(candidates.map((c) => c.id)).size !== candidates.length ||
    !candidates.some((c) => c.id === input.fixed)
  )
    throw new Error('候选编号必须唯一且包含固定候选。')
  let lastAt = 0
  const requests = list(input.requests, 1, 128).map((raw) => {
    const row = fields(raw, 'at model protocol intent alternatives ' + units)
    lastAt = count(row.at, 253402300799, lastAt)
    for (const key of units.split(' '))
      if (!key.startsWith('cache') || row[key] !== undefined) count(row[key], 1e9)
    const alternatives = list(row.alternatives ?? [], 0, 7).map(label)
    return { model: label(row.model), intent: label(row.intent), protocol: label(row.protocol), alternatives }
  })
  return { input, candidates, requests }
}

export function report(value: unknown, source: ReturnType<typeof batch>) {
  if (!record(value) || value.network !== false || value.version !== 1)
    throw new Error('本机模拟结果无法核实。')
  const { candidates, requests } = source
  return list(value.policies, 3, 3).map((raw, i) => {
    const policy = policies[i]
    if (!record(raw) || raw.policy !== policy) throw new Error('策略或顺序不匹配。')
    const decisions = list(raw.decisions, requests.length, requests.length).map((d, index) => {
      const request = requests[index]
      if (!record(d) || d.index !== index) throw new Error('请求顺序不匹配。')
      const route = candidates.find((c) => c.id === d.provider_id)
      const models = policy === 'adaptive' ? [request.model, ...request.alternatives] : [request.model]
      if (
        d.provider_id !== null
          ? !route ||
            route.protocol !== request.protocol ||
            (policy === 'fixed' && route.id !== source.input.fixed) ||
            route.model !== d.model ||
            !models.includes(route.model)
          : d.model !== null || d.estimated_usd !== null
      )
        throw new Error('模拟结果超出指定候选范围。')
      const evidence = list(d.candidates, candidates.length, candidates.length).map((candidate, j) => {
        if (!record(candidate) || candidate.id !== candidates[j].id) throw new Error('候选顺序不一致。')
        const bps = candidate.pressure_bps
        return {
          ...candidates[j],
          reason: label(candidate.reason),
          quota: label(candidate.quota),
          remaining: candidate.remaining === null ? null : count(candidate.remaining),
          pressure: bps === null ? null : count(bps, 10000, -10000) / 100,
        }
      })
      const quota = evidence.find((candidate) => candidate.id === d.provider_id)?.quota
      return {
        route,
        quota,
        reason: label(d.reason),
        price: d.estimated_usd === null ? null : money(d.estimated_usd),
        evidence,
      }
    })
    const picked = decisions.filter((d) => !!d.route)
    const switches = picked.filter((d, j) => j > 0 && d.route?.id !== picked[j - 1].route?.id).length
    const unknown = picked.filter((d) => d.price === null).length
    const subtotal = money(raw.estimated_usd)
    const quotaUnknown = picked.filter((d) => d.quota === 'unknown' || d.quota === 'expired').length
    const over = picked.filter((d) => d.quota === 'insufficient').length
    if (
      picked.length !== raw.selected ||
      raw.stopped !== requests.length - picked.length ||
      raw.switches !== switches ||
      raw.unknown_quota_requests !== quotaUnknown ||
      raw.over_quota_requests !== over ||
      usdUnits(subtotal) !== picked.reduce((sum, d) => sum + usdUnits(d.price ?? '0'), 0n) ||
      raw.unknown_requests !== unknown
    )
      throw new Error('路由汇总与逐次判定不一致。')
    return {
      policy,
      decisions,
      selected: picked.length,
      stopped: requests.length - picked.length,
      switches,
      unknown,
      subtotal: unknown === picked.length ? null : subtotal,
      quotaUnknown,
      over,
    }
  })
}

export const strategy: Record<Policy, string> = { fixed: '固定', ordered: '有序', adaptive: '自适应' }
const explanations: Record<string, string> = {
  fixed: '指定的候选',
  healthy_order: '健康且顺序靠前',
  half_open: '熔断冷却结束',
  ordered_backup: '有序后备',
  unknown_health: '健康未知',
  protocol_mismatch: '协议不匹配',
  model_mismatch: '型号不匹配',
  not_fixed: '非指定候选',
  unhealthy: '健康检查失败',
  circuit_open: '熔断中',
  quota_insufficient: '本次余量不足',
  known_health: '有健康证据',
  intent_match: '符合请求意图',
  quota_pace: '额度消耗较慢',
  known_quota: '额度已知',
  model_preference: '模型偏好',
  candidate_order: '同等条件按顺序',
  only_eligible: '唯一可用候选',
  no_eligible_route: '没有可用候选',
  unknown: '未知',
  expired: '窗口已过期',
  insufficient: '余额不足',
  within: '窗口内',
  ahead: '预计提前耗尽',
  code: '编程',
  general: '通用',
  summary: '摘要',
  reasoning: '推理',
}
export function reason(code: string) {
  const key = code.replace(/^lost_on_/, '')
  return (key === code ? '' : '落选 · ') + (Object.hasOwn(explanations, key) ? explanations[key] : key)
}
