import { isDiff } from './Diff'
import { record, type Fields } from '../contracts'
import { digest, id, labels, objects, revision, string, type Item, type Kind } from './controller'

export interface Profile {
  workspace?: string
  revision: number
  inherit: boolean
  changed: boolean
  items: Item[]
}

export const rowKey = (item: Pick<Item, 'kind' | 'id'>) => item.kind + '/' + item.id
export const native = (kind: Kind) => kind === 'provider' || kind === 'instance'
export const scope = (path?: string) => (path ? { workspace: path } : {})

export function item(row: Fields): Item {
  if (typeof row.kind !== 'string' || !Object.hasOwn(labels, row.kind)) throw new Error('项目配置种类无效。')
  const kind = row.kind as Kind
  const value = { kind, id: id(row.id), revision: revision(row.revision) }
  if (native(kind)) return value
  if (typeof row.enabled !== 'boolean') throw new Error('配置缺少启停选择。')
  return { ...value, enabled: row.enabled }
}

export function profiles(data: Fields) {
  const global = revision(data.global_revision, 0)
  const profiles: Profile[] = objects(data.profiles).map((row) => {
    if (row.workspace !== null && !string(row.workspace).startsWith('/'))
      throw new Error('无法核对项目路径。')
    return {
      workspace: string(row.workspace) || undefined,
      revision: revision(row.revision),
      inherit: row.inherit === true,
      changed: row.workspace_changed !== false,
      items: objects(row.items).map(item),
    }
  })
  if (
    (profiles.find((p) => !p.workspace)?.revision ?? 0) !== global ||
    profiles.length !== new Set(profiles.map((p) => p.workspace)).size
  )
    throw new Error('项目目录修订不一致。')
  return { profiles, global }
}

export function pin(row: Profile, global: number) {
  return row.workspace
    ? { workspace: row.workspace, if_global_revision: global, if_revision: row.revision }
    : { if_revision: row.revision }
}

export function instruction(row: Item) {
  const base = { id: row.id, revision: row.revision }
  if (row.kind === 'mcp')
    return { id: 'mcp.plan', input: { ...base, action: row.enabled ? 'enable' : 'disable' } }
  if (!native(row.kind)) return { id: 'resources.plan', input: { ...base, enabled: row.enabled } }
}

export function validateReview(data: Fields, row: Item) {
  const matched =
    row.kind === 'mcp'
      ? data.scope === 'default_client' &&
        data.safe === true &&
        data.verified === false &&
        Object.hasOwn(data, 'before') &&
        Object.hasOwn(data, 'after') &&
        data.action === (row.enabled ? 'enable' : 'disable')
      : data.scope === 'user' &&
        data.status === 'preview' &&
        isDiff(data.diff) &&
        !!string(data.file) &&
        data.kind === row.kind &&
        data.operation === 'set' &&
        data.enabled === row.enabled
  if (
    data.id !== row.id ||
    data.revision !== row.revision ||
    !matched ||
    data.changed !== true ||
    !digest(data.expect)
  )
    throw new Error('配置、修订或操作范围已经变化。请重新核对工作区。')
  return {
    expect: digest(data.expect),
    details: row.kind === 'mcp' ? { before: data.before, after: data.after } : undefined,
    file: string(data.file),
    diff: data.diff,
  }
}

export function history(data: Fields) {
  return objects(data.records).map((row) => {
    if (!record(row.item) || typeof row.at !== 'number') throw new Error('无法辨认操作记录。')
    return {
      receipt: id(row.receipt),
      at: row.at,
      workspace: string(row.workspace),
      item: item(row.item),
      status: string(row.status),
      uncertain: row.requires_review === true,
    }
  })
}

export function reviewedItems(data: Fields, profile: Profile, global: number) {
  if (
    data.workspace !== (profile.workspace ?? null) ||
    data.revision !== profile.revision ||
    data.global_revision !== global ||
    data.native_changes !== false
  )
    throw new Error('组合已改变，请刷新后重新选择。')
  const seen = new Set<string>()
  const rows = objects(data.items).map((row) => {
    const entry = item(row)
    const key = rowKey(entry)
    const source = string(row.source)
    if (seen.has(key) || !['global', 'workspace'].includes(source)) throw new Error('无法辨认条目来源。')
    seen.add(key)
    const origin = profile.workspace ? 'workspace' : 'global'
    const local = profile.items.find((i) => rowKey(i) === key)
    if (
      local
        ? source !== origin || entry.enabled !== local.enabled || entry.revision !== local.revision
        : !profile.workspace || !profile.inherit || source !== 'global'
    )
      throw new Error('条目与保存的组合不一致。')
    const op = instruction(entry)
    const status = string(row.status)
    const expect = digest(row.expect)
    if (
      status === 'ready' &&
      (!op ||
        !expect ||
        !record(row.owner) ||
        row.owner.id !== op.id.split('.')[0] ||
        row.shared !== true ||
        row.changed !== true ||
        !record(row.review) ||
        row.review.capability !== op.id ||
        !record(row.review.input) ||
        Object.keys(row.review.input).length !== Object.keys(op.input).length ||
        !Object.entries(op.input).every(([k, v]) => (row.review as { input: Fields }).input[k] === v))
    )
      throw new Error('原生配置的核对入口不一致。')
    return { entry, source, status, expect, message: string(row.help) || string(row.message) }
  })
  if (profile.items.some((row) => !seen.has(rowKey(row)))) throw new Error('配置项不完整。')
  return rows
}
