import { record, type Diagnostics, type ExecutionCounts, type ScriptStatus } from '../../contracts'

export interface ScriptRetry {
  enabled: ReadonlySet<string>
  run(id: string, generation: number): void
}

export const runtimes = { builtin: '静态内置', process_v1: '进程 v1', cordis: 'Cordis' }
export const modes = { cli: '单次命令', service: '常驻服务', stopped: '监控已停止' }
export const states = {
  starting: '正在启动', ready: '已就绪', waiting_runtime: '等待运行时',
  waiting_service: '等待依赖服务', backoff: '等待自动重启', paused: '已暂停',
}

export const failures: Record<string, string> = {
  busy: '繁忙', waiting: '等待就绪', revoked: '授权已撤回', timeout: '超时', dropped: '调用中断',
  cancelled: '已取消', forbidden: '权限不足', invalid: '请求无效', protocol: '协议错误',
  unavailable: '不可用', plugin_error: '插件错误', internal: '内部错误',
}

const workerErrors: Record<string, string> = {
  cordis_node_missing: '缺少 Node.js', cordis_node_version: 'Node.js 版本不兼容',
  cordis_runtime_invalid: '运行时文件异常', cordis_incompatible_runtime: '运行时不兼容',
  cordis_timeout: '超时', cordis_cleanup_failed: '清理失败', cordis_entry_invalid: '入口不可用',
  cordis_capability_mismatch: '能力声明不符', cordis_protocol: '协议错误', cordis_stale_generation: '代际已失效',
  cordis_invoke_failed: '调用失败', cordis_startup_failed: '启动失败', cordis_entry_mismatch: '入口摘要不符',
  cordis_identity_mismatch: '组件身份不符', plugin_unavailable: '插件不可用', cordis_unavailable: '服务不可用',
}

// A newer target may add categories. Never echo an unrecognized error value
// or the free-form output of a failing plugin into a management view.
export function category(code: string | null, worker = false) {
  const labels = worker ? workerErrors : failures
  return code === null ? '无' : Object.hasOwn(labels, code) ? labels[code] : '未知类别'
}

const id = (v: unknown) => typeof v === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(v)
const count = (v: unknown) => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0
const error = (v: unknown) => v === null || typeof v === 'string'

function counts(v: unknown, aggregate: boolean): v is ExecutionCounts {
  if (!record(v) || typeof v.runtime !== 'string' || !Object.hasOwn(runtimes, v.runtime) ||
      !(aggregate ? v.plugin === null : id(v.plugin))) return false
  const { errors } = v
  return [v.calls, v.active, v.succeeded, v.failed, v.restarts, v.average_us].every(count) &&
    error(v.last_error) && record(errors) && Object.keys(failures).every(key => count(errors[key]))
}

export function validMetrics(v: unknown): v is NonNullable<Diagnostics['metrics']> {
  return record(v) && count(v.omitted_calls) && count(v.omitted_restarts) &&
    Array.isArray(v.runtimes) && v.runtimes.every(row => counts(row, true)) &&
    Array.isArray(v.plugins) && v.plugins.every(row => counts(row, false))
}

export function validScripts(v: unknown): v is NonNullable<Diagnostics['scripts']> {
  return record(v) && typeof v.mode === 'string' && Object.hasOwn(modes, v.mode) &&
    count(v.generation) && Array.isArray(v.plugins) && v.plugins.every(row =>
      record(row) && id(row.plugin) && count(row.generation) &&
      typeof row.state === 'string' && Object.hasOwn(states, row.state) && count(row.attempts) &&
      (row.retry_in_ms === null || count(row.retry_in_ms)) && error(row.last_error) &&
      typeof row.retryable === 'boolean' && count(row.scopes))
}

type RetryPlan = Pick<ScriptStatus, 'state' | 'attempts' | 'generation'> & { id: string }
export function retryPlan(v: unknown): v is RetryPlan {
  return record(v) && id(v.id) && count(v.generation) && count(v.attempts) &&
    (v.state === 'paused' || v.state === 'waiting_runtime')
}
