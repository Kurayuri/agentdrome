import { useState } from 'react'
import { useRead, useReadEach } from '../dashboard'
import { appName } from '../contracts'
import { Notice } from '../ui'
import { servers, templates } from './Inventory'
import { labels, useList, type Catalog, type Item } from './controller'
import { native, pin, rowKey, type Profile } from './combinations'

type Reference = { id: string; name: string; app: string; revision: number; project?: string }
type Candidate = Item & { name?: string; project?: string }

// Work with explicit revisions. A catalog refresh must never upgrade a
// selection without the user choosing that revision in this form.
function mergeOptions(choices: Candidate[], current: Item[]) {
  const entries = new Map(choices.map((v) => [rowKey(v), v]))
  for (const old of current) if (!entries.has(rowKey(old))) entries.set(rowKey(old), old)
  return [...entries.values()]
}

export function Composer({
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
  const [workspace, setWorkspace] = useState(profile.workspace)
  const [inherit, setInherit] = useState(profile.inherit)
  const [items, setItems] = useState(profile.items)
  const mcps = useList(c, 'mcp.list', servers)
  const resources = useList(c, 'resources.list', templates)
  const providers = useRead<{ providers: Reference[] }>('provider.list')
  const [instances] = useReadEach<{ instances: Reference[] }>('instance.list', 'default', c.app)
  const choices: Candidate[] = [
    ...(mcps.data ?? []).map(({ id, revision }) => ({ id, revision, kind: 'mcp' as const, enabled: true })),
    ...(resources.data?.items ?? []).map(({ id, revision, kind }) => ({ id, revision, kind, enabled: true })),
    ...(providers.data?.providers ?? [])
      .filter((row) => row.app === c.app)
      .map(({ id, revision, name }) => ({ kind: 'provider' as const, id, revision, name })),
    ...(instances?.data?.instances ?? [])
      .filter((row) => !!workspace && row.project === workspace)
      .map(({ id, revision, name }) => ({ kind: 'instance' as const, id, revision, name })),
  ].filter(
    (row) => typeof row.id === 'string' && row.id && Number.isSafeInteger(row.revision) && row.revision > 0,
  )
  const entries = mergeOptions(choices, items)
  function select(row: Candidate, included: boolean, enabled = row.enabled) {
    const { kind, id, revision } = row
    const others = items.filter((x) => (native(kind) ? x.kind !== kind : rowKey(x) !== rowKey(row)))
    setItems(
      included
        ? [...others, native(kind) ? { kind, id, revision } : { kind, id, revision, enabled }]
        : others,
    )
  }
  const isWorkspace = workspace !== undefined
  const valid = items.length <= 32 && (!isWorkspace || workspace.startsWith('/'))
  const value = {
    ...pin({ ...profile, workspace }, global),
    ...(isWorkspace ? { inherit } : {}),
    items,
  }
  const save = c.write('projects.save')
  return (
    <form
      className="project-edit"
      aria-label="组合编辑器"
      onSubmit={(e) => {
        e.preventDefault()
        if (valid && save) {
          c.open(save, value, '核对并保存组合引用')
          cancel()
        }
      }}
    >
      <h3>
        {isWorkspace ? '工作区组合' : '应用全局组合'} · {appName(c.app)}
      </h3>
      {isWorkspace && (
        <>
          <label className="field">
            <span>项目绝对路径</span>
            <input
              value={workspace}
              required
              readOnly={!!profile.revision}
              placeholder="/home/me/work"
              onChange={(event) => {
                setWorkspace(event.target.value)
                setItems((old) => old.filter((i) => i.kind !== 'instance'))
              }}
            />
          </label>
          <label className="check-field">
            <input type="checkbox" checked={inherit} onChange={(e) => setInherit(e.target.checked)} />
            继承全局组合，项目同名条目优先
          </label>
        </>
      )}
      <p className="muted">
        保存只记录选择。供应商和受管实例分别至多选一个。启用或停用配置需在保存后逐项核对。
      </p>
      {(mcps.error || resources.error || providers.error || instances?.error) && (
        <Notice>部分目录不可用。请先检查绑定和授权。</Notice>
      )}
      {entries.length === 0 && <p>请先登记 MCP 服务、模板或供应商。</p>}
      {entries.map((row) => {
        const key = rowKey(row)
        const current = items.find((item) => rowKey(item) === key)
        const available = choices.some((v) => rowKey(v) === key)
        return (
          <div key={key} className="project-choice">
            <label className="check-field">
              <input
                type="checkbox"
                checked={!!current}
                onChange={(e) => select(row, e.target.checked)}
                disabled={!available && !current}
              />
              <span>
                {labels[row.kind]} · {row.name || row.id}
                <small>
                  修订 {current?.revision ?? row.revision}
                  {available ? '' : ' · 找不到此项'}
                </small>
              </span>
            </label>
            {current && current.revision !== row.revision && (
              <button className="btn small" type="button" onClick={() => select(row, true, current.enabled)}>
                采用修订 {row.revision}
              </button>
            )}
            {current && !native(row.kind) && (
              <select
                value={current.enabled ? 'on' : 'off'}
                aria-label={row.id + ' 的目标状态'}
                onChange={(e) => select(current, true, e.target.value === 'on')}
              >
                <option value="on">启用</option>
                <option value="off">停用</option>
              </select>
            )}
          </div>
        )
      })}
      <div className="project-actions">
        <span className="muted">已选 {items.length} / 32 项</span>
        <button type="button" className="btn small" onClick={cancel}>
          取消
        </button>
        <button className="btn primary small" disabled={!valid || !save}>
          预览组合
        </button>
      </div>
    </form>
  )
}
