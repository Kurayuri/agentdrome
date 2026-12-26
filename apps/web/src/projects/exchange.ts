import { record, type Fields } from '../contracts'
import { digest, id, objects, revision, string, type Item, type Target } from './controller'
import { rowKey } from './combinations'

const format = 'agentdrome-project-v1'
type Reference =
  | { kind: 'provider'; id: string; revision: number }
  | { kind: 'mcp'; id: string; enabled: boolean; digest: string }
  | { kind: 'skill' | 'prompt'; id: string; enabled: boolean; sha256: string; version: string }
export type Bundle = { format: string; app: Target; items: Reference[] }

function supported(value: Fields, keys: string[]) {
  return Object.keys(value).length === keys.length && keys.every((key) => Object.hasOwn(value, key))
}

// Validate both directions. A reference file may never contain a workspace,
// native instance, chat text, credential or arbitrary adapter payload.
export function referenceBundle(value: unknown, app: Target, wanted?: Item[]): Bundle {
  if (
    !record(value) ||
    !supported(value, ['format', 'app', 'items']) ||
    value.format !== format ||
    value.app !== app
  )
    throw new Error('引用包格式或目标应用不匹配。')
  const rows = objects(value.items)
  if (rows.length === 0 || rows.length > 32 || (wanted && wanted.length !== rows.length))
    throw new Error('请选择 1 到 32 个引用。')
  const items = rows.map((v): Reference => {
    const name = id(v.id)
    if (
      v.kind === 'provider' &&
      supported(v, ['kind', 'id', 'revision']) &&
      /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(name)
    )
      return { kind: v.kind, id: name, revision: revision(v.revision) }
    if (typeof v.enabled === 'boolean' && !/^(sk-|ghp_|github_pat_|xoxb-)/.test(name)) {
      if (
        v.kind === 'mcp' &&
        supported(v, ['kind', 'id', 'enabled', 'digest']) &&
        /^[a-z][a-z0-9_-]{0,39}$/.test(name) &&
        digest(v.digest)
      )
        return { kind: v.kind, id: name, enabled: v.enabled, digest: digest(v.digest) }
      if (
        (v.kind === 'skill' || v.kind === 'prompt') &&
        supported(v, ['kind', 'id', 'enabled', 'version', 'sha256']) &&
        /^[a-z0-9][a-z0-9-]{0,63}$/.test(name) &&
        digest(v.sha256) &&
        /^[0-9][0-9A-Za-z.+-]{4,63}$/.test(string(v.version))
      )
        return {
          kind: v.kind,
          id: name,
          enabled: v.enabled,
          version: string(v.version),
          sha256: digest(v.sha256),
        }
    }
    throw new Error('引用项存在非公开字段或信息不完整。')
  })
  if (items.length !== new Set(items.map(rowKey)).size) throw new Error('引用包中有重复条目。')
  if (
    wanted &&
    !items.every((entry, i) => {
      const previous = wanted[i]
      return (
        rowKey(previous) === rowKey(entry) &&
        (entry.kind === 'provider'
          ? previous.revision === entry.revision
          : previous.enabled === entry.enabled)
      )
    })
  )
    throw new Error('组合或导出范围已改变，请重新核对。')
  return { format, app, items }
}

export function download(bundle: Bundle) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(bundle, null, 2)], { type: 'application/json' }))
  try {
    const link = document.createElement('a')
    link.href = url
    link.download = 'agentdrome-project-' + bundle.app + '.json'
    link.click()
  } finally {
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  }
}
