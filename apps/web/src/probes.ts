import { record } from './contracts'

export const checks = {
  kicker: { name: 'Kicker', title: '额度窗口', capability: 'kicker.check' },
  lmfpd: { name: 'lmfpd', title: '模型指纹', capability: 'lmfpd.inspect' },
}

export type ProbeKind = keyof typeof checks

const statuses = {
  armed: '已授权',
  disabled: '已撤销',
  skipped: '已跳过',
  running: '执行中',
  unknown: '结果未知',
  ok: '已完成',
  match: '指纹匹配',
  mismatch: '指纹不匹配',
  inconclusive: '无法判定',
}

export const reasons = {
  clock_changed: '本机时间回退',
  interrupted: '执行中断',
  in_progress: '已有探测在执行',
  target_changed: '授权目标已变化',
  unverified: '未能核实目标',
  not_due: '未到检查时间',
  no_window: '没有新的可用窗口',
  too_soon: '未达到最短间隔',
  daily_limit: '已达当日次数上限',
  budget_exhausted: '当日预算不足',
  reader_unavailable: '只读检查不可用',
  stale_sample: '额度观测已过期',
  launch_failed: '启动失败',
  timeout: '执行超时',
  program_changed: '程序已变化',
  match: '符合预期',
  model_mismatch: '与预期模型不同',
  not_model: '不符合模型特征',
  unsupported_schema: '报告版本不支持',
  invalid_report: '报告无效',
  request_mismatch: '请求模型与报告不符',
  ambiguous_report: '无法唯一确定报告',
  cancelled: '检测已取消',
  inconsistent_counts: '报告计数不一致',
  no_samples: '缺少样本',
  unscorable: '样本无法评分',
  invalid_prediction: '预测与排名不符',
  uncalibrated: '概率未经校准',
  low_confidence: '置信度不足',
  mixed_evidence: '证据不一致',
  no_majority: '未过半数',
  disabled: '计划未授权',
}

function kind(value: unknown): value is ProbeKind {
  return value === 'kicker' || value === 'lmfpd'
}

function count(value: unknown, min = 0, max = Number.MAX_SAFE_INTEGER): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= min && value <= max
}

function timestamp(value: unknown): value is number | null {
  return value === null || count(value, 0, 253402300799)
}

function config(value: unknown, expected: ProbeKind) {
  if (
    !record(value) ||
    value.kind !== expected ||
    typeof value.model !== 'string' ||
    !/^[a-z0-9][a-z0-9._-]{0,159}$/i.test(value.model) ||
    value.model.includes('..') ||
    /^sk-/i.test(value.model) ||
    !count(value.every, 60, 86400) ||
    !count(value.max_runs, 1, 1440) ||
    !count(value.daily_microusd, 1, 1_000_000_000_000) ||
    !count(value.cost_microusd, 1, value.daily_microusd)
  )
    return
  return {
    model: value.model,
    every: value.every,
    maxRuns: value.max_runs,
    cost: value.cost_microusd,
    budget: value.daily_microusd,
  }
}

function job(value: unknown) {
  if (
    !record(value) ||
    !kind(value.kind) ||
    typeof value.enabled !== 'boolean' ||
    !timestamp(value.last_checked_at) ||
    !timestamp(value.last_attempt_at) ||
    !timestamp(value.next_check_at) ||
    !count(value.runs_today) ||
    !count(value.reserved_microusd)
  )
    return
  const plan = config(value.config, value.kind)
  if (value.enabled ? !plan : value.config !== null || value.next_check_at !== null) return
  // Stopping or replacing the schedule does not clear previous reservations.
  return {
    kind: value.kind,
    plan,
    checked: value.last_checked_at,
    attempted: value.last_attempt_at,
    next: value.next_check_at,
    runs: value.runs_today,
    reserved: value.reserved_microusd,
  }
}

function entry(value: unknown) {
  if (
    !record(value) ||
    !kind(value.kind) ||
    typeof value.id !== 'string' ||
    !value.id ||
    typeof value.status !== 'string' ||
    typeof value.reason !== 'string' ||
    !timestamp(value.started_at) ||
    value.started_at === null ||
    !timestamp(value.finished_at) ||
    !count(value.reserved_microusd)
  )
    return
  // Display only recognized codes. Never render arbitrary diagnostics or raw report data.
  const label = (labels: Record<string, string>, key: string, fallback: string) =>
    Object.hasOwn(labels, key) ? labels[key] : fallback
  return {
    id: value.id,
    kind: value.kind,
    started: value.started_at,
    finished: value.finished_at,
    status: label(statuses, value.status, '未知状态'),
    reason: value.reason && label(reasons, value.reason, '原因未识别'),
    reserved: value.reserved_microusd,
  }
}

export type ProbeJob = NonNullable<ReturnType<typeof job>>
export type ProbeEvent = NonNullable<ReturnType<typeof entry>>

export function probeState(value: unknown) {
  if (
    !record(value) ||
    value.day !== 'UTC' ||
    value.unit !== 'microusd' ||
    !Array.isArray(value.jobs) ||
    value.jobs.length !== 2 ||
    !Array.isArray(value.history) ||
    value.history.length > 64
  )
    return
  const jobs = value.jobs.map(job)
  const history = value.history.map(entry)
  if (
    !jobs.every((v) => v !== undefined) ||
    new Set(jobs.map((v) => v.kind)).size !== jobs.length ||
    !history.every((v) => v !== undefined) ||
    new Set(history.map((v) => v.id)).size !== history.length
  )
    return
  return { jobs, history }
}
