import { record, type Fields, type Snapshot } from '../contracts'

export const stages = ['request', 'privacy', 'event'] as const
export type Stage = (typeof stages)[number]
export type Filter = {
  stage: Stage
  id: string
  version: string
  digest: string
  timeout_ms: 2000
  on_error: 'stop'
}

export const stageTitle = { request: '请求转换', privacy: '隐私处理', event: '流式事件处理' }

export const stageRisk = {
  request: '可读取并修改完整请求原文，包括消息和工具参数。',
  privacy: '可读取并修改发往上游的完整请求正文，包括请求转换后的内容。',
  event: '可读取和处理每条 SSE 事件原文，包括回复和工具调用。流中止前可能已有输出并产生费用。',
}

export function isStage(value: unknown): value is Stage {
  return stages.some((s) => value === s)
}

const order = (f: Filter) => stages.indexOf(f.stage)

// The catalog is unordered. Saved grants, previews and history are ordered.
// Keep only public metadata, never a processor's input or output.
export function parseFilters(value: unknown, catalog = false): Filter[] | null {
  if (value === undefined && !catalog) return []
  if (!Array.isArray(value) || value.length > stages.length) return null
  const items: Filter[] = []
  for (const row of value) {
    if (!record(row)) return null
    const { stage, id, version, digest, timeout_ms, on_error } = row
    if (
      !isStage(stage) ||
      typeof id !== 'string' ||
      !/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$/.test(id) ||
      typeof version !== 'string' ||
      !/^[a-zA-Z0-9._+-]{1,128}$/.test(version) ||
      typeof digest !== 'string' ||
      !/^[a-f0-9]{64}$/.test(digest) ||
      timeout_ms !== 2000 ||
      on_error !== 'stop' ||
      items.some((f) => f.stage === stage) ||
      (!catalog && items.some((f) => f.id === id || order(f) > stages.indexOf(stage)))
    )
      return null
    items.push({ stage, id, version, digest, timeout_ms, on_error })
  }
  return items.sort((a, b) => order(a) - order(b))
}

export const sameFilter = (a: Filter, b: Filter) =>
  a.stage === b.stage &&
  a.id === b.id &&
  a.version === b.version &&
  a.digest === b.digest &&
  a.timeout_ms === b.timeout_ms &&
  a.on_error === b.on_error

export const sameFilters = (a: Filter[], b: Filter[]) =>
  a.length === b.length && a.every((filter, i) => sameFilter(filter, b[i]))

export function compatibleStage(stage: Stage, app: string, protocol?: string) {
  return stage !== 'request' || (app === 'codex' && (protocol === 'responses' || protocol === 'chat'))
}

export function filterTarget(snapshot: Snapshot, app: string, protocol: string) {
  const capability = 'gateway.local.' + protocol
  const owner = (snapshot.bindings ?? [])
    .filter(
      (b) =>
        b.capability === capability && (!b.app || b.app === app) && (!b.instance || b.instance === 'default'),
    )
    .sort((a, b) => b.app.length - a.app.length || b.instance.length - a.instance.length)[0]
  if (owner && owner.plugin !== 'gateway') return false
  const candidates = (snapshot.plugins ?? []).filter(
    (p) =>
      p.enabled &&
      p.status === 'ready' &&
      (!p.manifest.apps.length || p.manifest.apps.includes(app)) &&
      (!p.manifest.instances.length || p.manifest.instances.includes('default')) &&
      p.manifest.capabilities.some((c) => c.id === capability && c.version === 1),
  )
  return (
    (owner || candidates.length === 1) && candidates.some((p) => p.builtin && p.manifest.id === 'gateway')
  )
}

export function filterReferences(filters: Filter[]) {
  return filters.map(({ stage, id }) => ({ stage, id }))
}

// Check the host's preview even for requests opened from the command palette.
// Turning off the proxy or explicitly clearing the list always needs normal confirmation.
export function reviewFilters(input: Fields, result: unknown, app: string): Filter[] | null {
  const proposed = input.filters
  const after = record(result) && record(result.after) ? result.after : undefined
  const before = record(result) && record(result.before) ? result.before : undefined
  const items = parseFilters(after?.filters)
  if (!items) return null
  if (input.enabled === false) return after ? null : []
  if (proposed == null && (parseFilters(before?.filters)?.length ?? 1)) return null
  const refs = proposed ?? []
  if (
    !Array.isArray(refs) ||
    refs.length !== items.length ||
    !items.every((f, i) => record(refs[i]) && refs[i].stage === f.stage && refs[i].id === f.id)
  )
    return null
  const routes = after ? [after] : []
  if (after?.routing != null) {
    if (!record(after.routing) || !Array.isArray(after.routing.alternatives)) return null
    for (const alternative of after.routing.alternatives) {
      if (!record(alternative) || !record(alternative.route)) return null
      routes.push(alternative.route)
    }
  }
  for (const route of routes) {
    const extra = parseFilters(route.filters)
    if (!extra || !sameFilters(items, extra)) return null
    if (
      items.length &&
      (!record(route.adapter) ||
        route.adapter.id !== 'gateway' ||
        route.adapter.digest != null ||
        route.app !== app ||
        typeof route.protocol !== 'string' ||
        route.protocol !== after?.protocol ||
        !items.every((f) => compatibleStage(f.stage, app, String(route.protocol))))
    )
      return null
  }
  return items
}
