import { record } from '../../contracts'

export const labels = {
  start: '启动业务', stop: '停止业务', restart: '重启业务',
  install: '安装用户服务', background: '转到后台', uninstall: '卸载用户服务',
  enable: '启用自启', disable: '关闭自启',
} as const
export const phases = {
  accepted: '已受理，等待交接', switching: '进程交接中',
  completed: '已核对', failed: '执行失败', interrupted: '执行中断',
} as const
export const units = {
  unavailable: '用户管理器不可用', conflict: '单元与当前安装不符',
  missing: '尚未安装', legacy: '旧版单元已停用', enabled: '已启用自启', disabled: '已关闭自启',
} as const

export type Intent = keyof typeof labels
interface Receipt {
  id: string
  intent: Intent
  stage: keyof typeof phases
  at: number
}

export interface ServiceStatus {
  manager_pid: number | null
  process_pid: number | null
  maintenance_pid: number | null
  unexpected_exit: number | null
  version: string
  unit: {
    name: string | null
    background: boolean
    linger: boolean | null
    state: keyof typeof units
  }
  revision: number
  generation: string | null
  latest: Receipt | null
  available: Intent[]
}

const validPid = (pid: unknown) => pid === null || (typeof pid === 'number' && Number.isSafeInteger(pid) && pid > 0)
const validId = (id: unknown) => typeof id === 'string' && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id)
const intent = (key: unknown) => typeof key === 'string' && Object.hasOwn(labels, key)

export function validStatus(input: unknown): input is ServiceStatus {
  if (!record(input) || typeof input.version !== 'string' || !Number.isSafeInteger(input.revision) ||
    (input.unexpected_exit !== null && !Number.isSafeInteger(input.unexpected_exit)) ||
    !validPid(input.process_pid) || !validPid(input.manager_pid) || !validPid(input.maintenance_pid) ||
    !!input.process_pid === !!input.maintenance_pid || !Array.isArray(input.available) ||
    !input.available.every(intent) || new Set(input.available).size !== input.available.length) return false
  const { unit, latest } = input
  if (!record(unit) || typeof unit.background !== 'boolean' ||
    (unit.linger !== null && typeof unit.linger !== 'boolean') ||
    (unit.name !== null && (typeof unit.name !== 'string' || !/^agentdrome-[0-9a-f]{16}\.service$/.test(unit.name))) ||
    typeof unit.state !== 'string' || !Object.hasOwn(units, unit.state)) return false
  if (input.manager_pid === null) {
    return input.available.length === 0 && input.generation === null && input.maintenance_pid === null && latest === null
  }
  return validId(input.generation) && input.manager_pid !== (input.process_pid ?? input.maintenance_pid) &&
    (latest === null || (record(latest) && validId(latest.id) && intent(latest.intent) &&
      typeof latest.stage === 'string' && Object.hasOwn(phases, latest.stage) && Number.isSafeInteger(latest.at)))
}
