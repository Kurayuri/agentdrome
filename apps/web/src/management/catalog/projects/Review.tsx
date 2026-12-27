import { useEffect, useRef, useState } from 'react'
import type { Fields } from '../../../contracts'
import { instruction, reviewedItems, rowKey, scope, validateReview, type Profile } from '../../../projects/combinations'
import { labels } from '../../../projects/controller'
import { TextDiff } from '../../../projects/Diff'
import { download, referenceBundle } from '../../../projects/exchange'
import { Notice, Pending } from '../../../ui'
import { toggle, useAccess, useReport, type App } from '../shared'
import { status, useParsed } from './model'

type Step = ReturnType<typeof reviewedItems>[number]

function Difference({ app, profile, step }: { app: App; profile: Profile; step: Step }) {
  const { allowed, preview } = useAccess(app)
  const { entry } = step
  const op = instruction(entry)!
  const result = useReport<Fields>(app, entry.kind === 'mcp' ? 'projects.mcp_plan' : 'projects.resources_plan', op.input)
  if (result?.failed) return <Notice>无法核实配置差异，请检查目标状态后重新预演。</Notice>
  if (!result?.data) return <Pending />
  let checked: ReturnType<typeof validateReview>
  try { checked = validateReview(result.data, entry) } catch {
    return <Notice>实际状态和组合不一致，请刷新后重新核对。</Notice>
  }
  return <section className="grid gap-2" aria-label="单项差异">
    <strong>核对 {entry.id} · {entry.enabled ? '启用' : '停用'}</strong>
    {checked.details ? <pre className="whitespace-pre-wrap break-all">
      {JSON.stringify({ 之前: checked.details.before, 之后: checked.details.after }, null, 2)}
    </pre> : <><small>{checked.file}</small><TextDiff value={checked.diff} /></>}
    <div><button className="btn primary" disabled={!allowed('projects.apply')} onClick={() =>
      void preview('projects.apply', {
        app, ...scope(profile.workspace), kind: entry.kind, id: entry.id, expect: step.expect, review: checked.expect,
      })}>预演应用这一项</button></div>
  </section>
}

export function Review({ app, profile, global, close }: {
  app: App; profile: Profile; global: number; close(): void
}) {
  const { allowed, query } = useAccess(app)
  const result = useParsed(app, 'projects.plan', data => reviewedItems(data, profile, global), scope(profile.workspace))
  const [selection, select] = useState<string[]>([])
  const [active, show] = useState('')
  const [error, fail] = useState(false)
  const pending = useRef<AbortController | undefined>(undefined)
  useEffect(() => () => pending.current?.abort(), [])
  const chosen = (result.data ?? []).filter(row => selection.includes(rowKey(row.entry))).map(row => row.entry)
  async function save() {
    pending.current?.abort()
    const ctrl = new AbortController()
    pending.current = ctrl
    fail(false)
    try {
      const include = chosen.map(({ id, kind }) => ({ id, kind }))
      const data = await query('projects.export', { app, ...scope(profile.workspace), include }, ctrl.signal)
      if (!ctrl.signal.aborted) download(referenceBundle(data, app, chosen))
    } catch { if (!ctrl.signal.aborted) fail(true) }
  }
  return <section className="panel grid gap-3 p-4" aria-label="核对组合">
    <h3>{profile.workspace ?? '应用全局'} · 修订 {profile.revision}</h3>
    <p>组合按工作区选择，写入客户端会影响本机其他工作区。每次只应用一项。</p>
    {result.failed ? <Notice>组合或依赖已变化，请重新核对。</Notice> : !result.data ? <Pending /> :
      !result.data.length ? <small>当前组合没有条目。</small> : result.data.map(step => {
        const { entry } = step
        const key = rowKey(entry)
        const check = entry.kind === 'mcp' ? 'projects.mcp_plan' : 'projects.resources_plan'
        return <article key={key} className="grid gap-2 border-b pb-3" aria-label={entry.id}>
          <strong>{labels[entry.kind]} · {entry.id} · {step.source === 'global' ? '全局' : '工作区'} · {status[step.status] ?? '需单独核对'}</strong>
          {step.message && <small>{step.message}</small>}
          <div className="flex flex-wrap gap-3">
            {entry.kind !== 'instance' && <label className="check-field">
              <input type="checkbox" checked={selection.includes(key)} onChange={() => select(toggle(selection, key))} />
              导出 {entry.id}
            </label>}
            {step.status === 'ready' && instruction(entry) && <button className="btn small"
              disabled={!allowed(check)} onClick={() => show(active === key ? '' : key)}>{active === key ? '收起差异' : '核对单项差异'}</button>}
          </div>
          {step.status === 'ready' && active === key && <Difference app={app} profile={profile} step={step} />}
        </article>
      })}
    <small>导出包只含勾选的公开引用，不含路径、模板正文、实例或登录信息。</small>
    <div className="flex flex-wrap gap-2">
      <button className="btn" disabled={!allowed('projects.export') || !chosen.length || chosen.length > 32}
        onClick={() => void save()}>导出引用（{chosen.length}）</button>
      <button className="btn" onClick={close}>关闭核对</button>
    </div>
    {error && <Notice>公开引用未通过核对，未下载文件。</Notice>}
  </section>
}
