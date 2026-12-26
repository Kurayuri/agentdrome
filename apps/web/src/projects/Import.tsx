import { useRef, useState } from 'react'
import { useRead } from '../dashboard'
import { appName } from '../contracts'
import type { Provider } from '../Accounts'
import { Notice } from '../ui'
import { servers } from './Inventory'
import { labels, useList, type Catalog } from './controller'
import { pin, rowKey, type Profile } from './combinations'
import { referenceBundle, type Bundle } from './exchange'

export function Import({
  catalog: c,
  profile,
  global,
  cancel,
}: {
  catalog: Catalog
  profile: Profile
  global: number
  cancel: () => void
}) {
  const [target, setTarget] = useState(profile.workspace)
  const [bundle, setBundle] = useState<Bundle>()
  const [error, setError] = useState('')
  const [selected, setSelected] = useState<Record<string, string>>({})
  const [reading, setReading] = useState(false)
  const sequence = useRef(0)
  const mcps = useList(c, 'mcp.list', servers)
  const providers = useRead<{ providers: Provider[] }>('provider.list')
  async function read(file?: File) {
    const ticket = ++sequence.current
    setSelected({})
    setBundle(undefined)
    setError('')
    setReading(!!file)
    if (!file) return
    try {
      if (file.size > 65536) throw new Error('引用包不能超过 64 KiB。')
      const value = JSON.parse(await file.text())
      if (ticket === sequence.current) setBundle(referenceBundle(value, c.app))
    } catch (e) {
      if (ticket === sequence.current)
        setError(e instanceof Error && !(e instanceof SyntaxError) ? e.message : '无法解析引用包。')
    } finally {
      if (ticket === sequence.current) setReading(false)
    }
  }
  const rows = (bundle?.items ?? []).map((entry) => {
    const key = rowKey(entry)
    const choices =
      entry.kind === 'mcp'
        ? (mcps.data ?? []).filter(
            (row) => row.supported && row.id === entry.id && row.digest === entry.digest,
          )
        : entry.kind === 'provider'
          ? (providers.data?.providers ?? []).filter((row) => row.app === c.app)
          : undefined
    const value = (row: { id: string; revision: number }) => row.id + '/' + row.revision
    const options = choices?.map((row) => ({
      id: row.id,
      value: value(row),
      revision: row.revision,
      label: ('name' in row ? row.name + ' · ' : '') + row.id + ' · 修订 ' + row.revision,
    }))
    const binding = options?.find((row) => row.value === selected[key])
    return { entry, key, options, binding }
  })
  const bindings = rows.flatMap(({ entry, binding }) =>
    binding ? [{ kind: entry.kind, id: entry.id, target_id: binding.id, revision: binding.revision }] : [],
  )
  const ready =
    c.write('projects.import') &&
    bundle &&
    (target === undefined || target.startsWith('/')) &&
    rows.every((row) => !row.options || !!row.binding)
  return (
    <form
      className="project-edit"
      aria-label="导入引用包"
      onSubmit={(event) => {
        event.preventDefault()
        if (!ready) return
        c.open(
          c.write('projects.import'),
          { ...pin({ ...profile, workspace: target }, global), bundle, bindings },
          '预览合并公开引用',
        )
        cancel()
      }}
    >
      <h3>
        导入到 {appName(c.app)} · {profile.revision ? target || '全局组合' : '新工作区'}
      </h3>
      {!profile.revision && (
        <label className="field">
          <span>项目绝对路径</span>
          <input value={target ?? ''} required onChange={(e) => setTarget(e.target.value)} />
        </label>
      )}
      <label className="field">
        <span>引用包文件</span>
        <input type="file" accept=".json,application/json" onChange={(e) => void read(e.target.files?.[0])} />
      </label>
      <p className="muted">
        逐项确认本机对应关系。MCP 声明摘要包含 ID，请先在本机登记相同 ID
        和声明。技能和提示词按版本与内容摘要核对。
        合并引用会覆盖同名选择，保留其他条目，不会在客户端启用配置。
      </p>
      {error && <Notice>{error}</Notice>}
      {rows.map(({ entry, key, options, binding }) => (
        <div key={key} className="project-choice">
          <span>
            <strong>
              {labels[entry.kind]} · {entry.id}
            </strong>
            <small>
              {'version' in entry ? entry.version + ' · ' : ''}
              {entry.kind === 'provider' ? '来源修订 ' + entry.revision : entry.enabled ? '启用' : '停用'}
            </small>
          </span>
          {options &&
            (options.length ? (
              <select
                value={binding?.value ?? ''}
                required
                aria-label={'本机对应项 ' + entry.id}
                onChange={(e) => setSelected({ ...selected, [key]: e.target.value })}
              >
                <option value="">请选择本机对应项</option>
                {options.map((row) => (
                  <option key={row.value} value={row.value}>
                    {row.label}
                  </option>
                ))}
              </select>
            ) : (
              <span>本机缺少匹配项，请先登记并核对权限。</span>
            ))}
        </div>
      ))}
      <div className="project-actions">
        <button className="btn small" type="button" onClick={cancel}>
          取消
        </button>
        <button className="btn small primary" disabled={!ready || reading}>
          预览合并
        </button>
      </div>
    </form>
  )
}
