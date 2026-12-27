import { record } from '../../contracts'

export interface Build {
  id: string
  version: string
  sha256: string
  platform: string
  manager: number
  data: number
}

export const labels = {
  switch: '切换版本', rollback: '回退版本', backup: '创建加密备份',
  verify: '核验备份', restore: '隔离恢复',
}
export const phases = {
  accepted: '已受理，等待交接', preparing: '正在准备冷备份', probe: '正在隔离试启动',
  starting: '正在启动服务', reverting: '正在恢复原版本', interrupted: '交接中断，未执行',
  recovered: '操作失败，已回到先前状态', failed: '服务未恢复', healthy: '健康检查通过', completed: '操作完成，保持维护模式',
}

export interface Receipt {
  id: string
  node: string
  at: number
  change: { type: keyof typeof labels; archive?: string }
  phase: keyof typeof phases
  from: Build
  to: Build
  backup?: { id: string; bytes: number; files: number; sha256: string }
}

export interface Report {
  node: string
  maintenance: boolean
  current: Build
  previous?: Build
  pid: number
  healthy: boolean
  key_id: string
  history: Receipt[]
  releases: Build[]
  free: number
  required: number
  installation: string | null
}

export interface Peer {
  node: string
  name: string
  online: boolean
  observed: boolean
  delegated: boolean
  version: string | null
  digest: string | null
  healthy: boolean
  pilot: boolean
  rollback: boolean
  allow: boolean
  phase: Receipt['phase'] | null
  verified: boolean
  attempt: { id: string; pilot: boolean; rollback: boolean; approval: string } | null
}

export interface Fleet {
  observed_at: number
  installation: string | null
  release: Build
  blocked: boolean
  halted: boolean
  peers: Peer[]
}

const text = (v: unknown): v is string => typeof v === 'string' && !!v
const digest = (v: unknown) => text(v) && /^[a-f0-9]{64}$/.test(v)
const quantity = (v: unknown) => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0
const flag = (v: unknown) => typeof v === 'boolean'
const version = (v: unknown) => text(v) && /^\d+\.\d+\.\d+$/.test(v)
const build = (v: unknown) => record(v) && text(v.id) && version(v.version) && digest(v.sha256) &&
  text(v.platform) && quantity(v.manager) && quantity(v.data)
const receipt = (v: unknown, id: string) => record(v) && v.node === id && text(v.id) && quantity(v.at) &&
  record(v.change) && text(v.change.type) && Object.hasOwn(labels, v.change.type) &&
  (v.change.archive === undefined || text(v.change.archive)) && text(v.phase) && Object.hasOwn(phases, v.phase) &&
  build(v.from) && build(v.to) && (v.backup === null || (record(v.backup) && v.backup.id === v.id &&
    quantity(v.backup.bytes) && quantity(v.backup.files) && digest(v.backup.sha256)))

export function validReport(v: unknown, node: string): v is Report {
  return record(v) && v.node === node && quantity(v.pid) && flag(v.healthy) && flag(v.maintenance) && digest(v.key_id) &&
    build(v.current) && (v.previous === null || build(v.previous)) &&
    Array.isArray(v.releases) && v.releases.length <= 24 && v.releases.every(build) &&
    Array.isArray(v.history) && v.history.length <= 16 && v.history.every(row => receipt(row, node)) &&
    quantity(v.free) && quantity(v.required) && (v.installation === null || text(v.installation))
}

function peer(v: unknown) {
  return record(v) && text(v.node) && text(v.name) &&
    [v.online, v.observed, v.healthy, v.delegated, v.pilot, v.rollback, v.allow, v.verified].every(flag) &&
    (v.version === null || version(v.version)) && (v.digest === null || digest(v.digest)) &&
    (v.phase === null || (text(v.phase) && Object.hasOwn(phases, v.phase))) &&
    (v.attempt === null || (record(v.attempt) && text(v.attempt.id) && text(v.attempt.approval) &&
      flag(v.attempt.rollback) && flag(v.attempt.pilot)))
}

export function validFleet(v: unknown): v is Fleet {
  return record(v) && quantity(v.observed_at) && build(v.release) && flag(v.halted) && flag(v.blocked) &&
    (v.installation === null || text(v.installation)) && Array.isArray(v.peers) && v.peers.every(peer)
}

export function available(candidate: Build, current: Build) {
  if (candidate.platform !== current.platform || candidate.data !== current.data || candidate.manager !== current.manager) return false
  const from = current.version.split('.').map(Number)
  const to = candidate.version.split('.').map(Number)
  const first = to.findIndex((item, i) => item !== from[i])
  return first >= 0 && to[first] > from[first]
}
