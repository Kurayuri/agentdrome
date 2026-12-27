import { useRef, useState } from 'react'
import { native, pin, rowKey, type Profile } from '../../../projects/combinations'
import { labels, type Item } from '../../../projects/controller'
import { referenceBundle, type Bundle } from '../../../projects/exchange'
import { Notice } from '../../../ui'
import { useAccess, useReport, type App } from '../shared'
import { servers, templates, useParsed } from './model'

type Choice = Item & { name?: string }
type Definition = {
  id: string
  revision: number
  name: string
  workspace: string | null
  status: string
}
type Provider = { id: string; revision: number; name: string }

function Import({ app, choices, profile, global, close }: {
  app: App; choices: Choice[]; profile: Profile; global: number; close(): void
}) {
  const { preview } = useAccess(app)
  const [file, select] = useState<File>()
  const source = useRef<HTMLInputElement>(null)
  const [bundle, load] = useState<Bundle>()
  const [error, fail] = useState(false)
  const [mapped, link] = useState<Record<string, string>>({})
  const refs = (bundle?.items ?? []).filter(item => ['provider','mcp'].includes(item.kind))
  const bindings = refs.flatMap(ref => {
    const target = choices.find(option => option.kind === ref.kind && option.id === mapped[rowKey(ref)])
    return target ? [{ kind: ref.kind, id: ref.id, target_id: target.id, revision: target.revision }] : []
  })
  async function inspect() {
    if (!file || !file.size || file.size > 65536) return fail(true)
    try {
      const text = await file.text()
      if (source.current?.files?.[0] === file) load(referenceBundle(JSON.parse(text), app))
    } catch {
      if (source.current?.files?.[0] === file) fail(true)
    }
  }
  return <div className="grid gap-3">
    <label className="field">项目引用包<input ref={source} type="file" accept=".json" onChange={event => {
      select(event.target.files?.[0]); load(undefined); link({}); fail(false)
    }} /></label>
    <div><button className="btn small" disabled={!file} onClick={() => void inspect()}>检查公开引用</button></div>
    {error && <Notice>引用包超过 64 KiB、格式有误或目标应用不匹配。</Notice>}
    {bundle?.items.map(item => <div key={rowKey(item)}>
      {item.kind === 'provider' || item.kind === 'mcp' ?
        <label className="field">{item.id} 对应本机{labels[item.kind]}
          <select value={mapped[rowKey(item)] ?? ''} onChange={event => link({ ...mapped, [rowKey(item)]: event.target.value })}>
            <option value="">请选择本机对应项</option>
            {choices.filter(row => row.kind === item.kind).map(row =>
              <option key={row.id} value={row.id}>{row.name ?? row.id} · 修订 {row.revision}</option>)}
          </select>
        </label> : <small>{labels[item.kind]} · {item.id} · {item.version} · 按版本和摘要精确匹配</small>}
    </div>)}
    <div><button className="btn primary" disabled={!bundle || bindings.length !== refs.length}
      onClick={() => void preview('projects.import', { app, ...pin(profile, global), bundle, bindings }, close)}>预演合并引用</button></div>
  </div>
}

export function Composition({ app, profile, global, merge, close }: {
  app: App; profile: Profile; global: number; merge: boolean; close(): void
}) {
  const { preview, allowed } = useAccess(app)
  const [inherit, toggle] = useState(profile.inherit)
  const [selected, select] = useState(profile.items)
  const mcps = useParsed(app, 'projects.mcp_list', servers)
  const resources = useParsed(app, 'projects.resources_list', templates)
  const providers = useReport<{ providers: Provider[] }>(app, 'projects.providers')
  const workspace = !merge && profile.workspace
  const definitions = useReport<{ definitions: Definition[] }>(app, 'handoff.definitions', {}, !!workspace)
  const choices: Choice[] = [
    ...(mcps.data ?? []).map(({ id, revision }) => ({ kind: 'mcp' as const, id, revision, enabled: true })),
    ...(resources.data?.items ?? []).map(({ id, revision, kind }) => ({ kind, id, revision, enabled: true })),
    ...(providers?.data?.providers ?? []).map(({ id, revision, name }) => ({ kind: 'provider' as const, id, revision, name })),
    ...(definitions?.data?.definitions ?? [])
      .filter(row => row.status === 'configured' && row.workspace === workspace)
      .map(({ id, revision, name }) => ({ kind: 'instance' as const, id, revision, name })),
  ]
  const entries = [...choices, ...profile.items.filter(item => choices.every(row => rowKey(item) !== rowKey(row)))]
  function set(choice: Choice, include: boolean) {
    const { kind, id, revision, enabled } = choice
    const next = selected.filter(item => rowKey(item) !== rowKey(choice) &&
      !(include && native(kind) && item.kind === kind))
    if (include) next.push({ id, kind, revision, ...enabled === undefined ? {} : { enabled } })
    select(next)
  }
  return <section className="panel grid gap-3 p-4" aria-label="组合编辑器">
    <h3>{profile.workspace ?? '应用全局'} · {merge ? '合并公开引用' : '选择引用'}</h3>
    <small>保存只登记引用。启用 MCP 服务、技能和提示词时，每一项都要单独核实。供应商在对应的管理页启用。</small>
    {(mcps.failed || resources.failed || providers?.failed || definitions?.failed) && <Notice>部分目录不可用，请核对已授权的应用范围。</Notice>}
    {workspace && <small>{allowed('handoff.definitions')
      ? '可选择一个当前工作区的受管实例。这里只引用 v1 启动定义，不会启动进程。'
      : '选择受管实例需委托此应用的 v1 启动定义读取权限。既有引用可保留或移除。'}</small>}
    {merge ? <Import app={app} choices={choices} profile={profile} global={global} close={close} /> : <>
      {profile.workspace && <label className="check-field">
        <input type="checkbox" checked={inherit} onChange={event => toggle(event.target.checked)} />继承全局组合
      </label>}
      {entries.map((row: Choice) => {
        const item = selected.find(i => rowKey(i) === rowKey(row))
        const available = choices.includes(row)
        return <div className="flex flex-wrap gap-3" key={rowKey(row)}>
          <label className="check-field">
            <input type="checkbox" checked={!!item} disabled={!item && !available}
              onChange={event => set(row, event.target.checked)} />
            {labels[row.kind]} · {row.name ?? row.id} · 修订 {item?.revision ?? row.revision}{available ? '' : ' · 旧引用'}
          </label>
          {item && available && item.revision !== row.revision && <button className="btn small"
            onClick={() => set({ ...row, enabled: item.enabled }, true)}>采用修订 {row.revision}</button>}
          {item?.enabled !== undefined && <label className="check-field">
            <input type="checkbox" checked={item.enabled} onChange={event => set({ ...item, enabled: event.target.checked }, true)} />
            计划启用
          </label>}
        </div>
      })}
      <div><button className="btn primary" disabled={selected.length > 32}
        onClick={() => void preview('projects.save', {
          app, ...pin(profile, global), items: selected, ...profile.workspace ? { inherit } : {},
        }, close)}>核对并保存引用</button></div>
    </>}
    <div><button className="btn" onClick={close}>关闭编辑器</button></div>
  </section>
}
