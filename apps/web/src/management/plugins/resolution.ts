import { record } from '../../contracts'

export type Lookup = { capability: string; version: number; app: string; instance: string }
export type Point = Lookup & { node: string; plugin: string | null }
export type Edge = { consumer: Point; provider: Point; reason: string | null }
export type Resolution = Lookup & {
  node: string
  generation: number
  selected: string | null
  owner: string | null
  via: string | null
  error: { code: string } | null
  dependencies: { status: string; reason: string | null; chain: Point[] } | null
  candidates: { plugin: string; version: number | null; reason: string }[]
  omitted: number
  edges: Edge[]
  omitted_edges: number
}

const identifier = (id: unknown): id is string => typeof id === 'string' && /^[A-Za-z0-9][A-Za-z0-9_.-]{0,95}$/.test(id)
const nullable = (id: unknown) => id === null || identifier(id)
const count = (n: unknown) => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0
const version = (n: unknown) => typeof n === 'number' && Number.isInteger(n) && n > 0 && n <= 65535

export function validLookup(input: Lookup) {
  return identifier(input.capability) && version(input.version) &&
    (input.app === '' || identifier(input.app)) && identifier(input.instance)
}

// This is a read-only report, not an invocation. Refuse to mix services
// from another registry, application or instance into the current view.
export function validResolution(value: unknown, node: string, input: Lookup): value is Resolution {
  const sameTarget = (item: unknown) => record(item) && item.node === node &&
    item.app === input.app && item.instance === input.instance
  const point = (item: unknown) => record(item) && sameTarget(item) && nullable(item.plugin) &&
    identifier(item.capability) && version(item.version)
  if (!record(value) || !sameTarget(value) || value.capability !== input.capability ||
    value.version !== input.version || !count(value.generation) || !nullable(value.selected) ||
    !nullable(value.owner) || !nullable(value.via)) return false
  const { error, dependencies, candidates, edges } = value
  return (error === null || record(error) && identifier(error.code)) &&
    (dependencies === null || record(dependencies) && identifier(dependencies.status) &&
      nullable(dependencies.reason) && Array.isArray(dependencies.chain) && dependencies.chain.every(point)) &&
    Array.isArray(candidates) && count(value.omitted) && candidates.every(item => record(item) &&
      identifier(item.plugin) && (item.version === null || version(item.version)) && identifier(item.reason)) &&
    Array.isArray(edges) && count(value.omitted_edges) && edges.every(edge => record(edge) &&
      point(edge.consumer) && point(edge.provider) && nullable(edge.reason))
}

const reasons: Record<string, string> = {
  selected: '已选中', unique: '唯一可用实现', binding: '按绑定选择', target_owner: '目标指定的实现',
  ready: '已就绪', waiting: '等待依赖', failed: '核对失败',
  missing: '缺少可用的依赖', missing_plugin: '指定插件未登记', capability_missing: '未提供此能力',
  forbidden: '缺少权限或调用受限', host_only: '宿主专用能力，禁止注入',
  version_mismatch: '能力版本不匹配', cycle: '循环依赖', limit: '超出依赖检查上限',
  ambiguous: '存在多个可用实现，请核对绑定', unavailable: '没有可用实现',
  invalid_request: '请核对目标应用与实例', disabled: '插件已停用', incomplete_group: '能力组不完整',
  unsupported_app: '不支持此应用', unsupported_instance: '不支持此实例',
  bound_elsewhere: '已指定其他实现', eligible: '符合条件，尚未选定', policy_blocked: '受策略限制',
}

export function explain(code: string) {
  return Object.hasOwn(reasons, code) ? reasons[code] : '未识别的状态（' + code + '）'
}
