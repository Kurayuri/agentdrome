import { useState } from 'react'
import type { Fields } from '../../../contracts'
import { history, item, pin, type Profile } from '../../../projects/combinations'
import { labels, objects, revision } from '../../../projects/controller'
import { Notice, Pending, time } from '../../../ui'
import { useAccess, type App } from '../shared'
import { Composition } from './Composition'
import { Review } from './Review'
import { status, useParsed } from './model'

function list(data: Fields) {
  const global = revision(data.global_revision, 0)
  if (!Array.isArray(data.workspaces) || !data.workspaces.every(name => typeof name === 'string' && name && !name.includes('/')))
    throw new Error()
  const workspaces = data.workspaces as string[]
  const profiles: Profile[] = objects(data.profiles).map(row => {
    const workspace = row.workspace
    if (workspace !== null && (typeof workspace !== 'string' || !workspaces.includes(workspace))) throw new Error()
    return { workspace: workspace ?? undefined, inherit: row.inherit === true, revision: revision(row.revision),
      changed: row.workspace_changed !== false, items: objects(row.items).map(item) }
  })
  if ((profiles.find(profile => !profile.workspace)?.revision ?? 0) !== global ||
    profiles.length !== new Set(profiles.map(profile => profile.workspace)).size) throw new Error()
  return { global, workspaces, profiles }
}

function History({ app }: { app: App }) {
  const { preview, allowed } = useAccess(app)
  const result = useParsed(app, 'projects.history', history)
  const [confirmed, confirm] = useState('')
  return <section className="panel grid gap-2 p-4" aria-label="组合发布记录">
    <h3>组合发布记录</h3>
    {result.failed ? <Notice>无法回读发布记录。</Notice> : !result.data ? <Pending /> :
      !result.data.length ? <small>暂无发布记录。</small> : result.data.map(row =>
        <article className="grid gap-2 border-b pb-3" key={row.receipt} aria-label={row.item.id}>
          <strong>{row.item.id} · {row.workspace || '应用全局'} · {status[row.status] ?? '待复核'}</strong>
          <small>{time(row.at)} · {row.receipt}</small>
          {row.uncertain ? <>
            <label className="check-field"><input type="checkbox" checked={confirmed === row.receipt}
              onChange={e => confirm(e.target.checked ? row.receipt : '')} />已独立核实实际文件和客户端回执</label>
            <div><button className="btn small" disabled={confirmed !== row.receipt || !allowed('projects.review')}
              onClick={() => void preview('projects.review', { app, receipt: row.receipt, reviewed: true })}>复核未确认记录</button></div>
          </> : row.status === 'applied' && <div>
            <button className="btn small" disabled={!allowed('projects.rollback')}
              onClick={() => void preview('projects.rollback', { app, receipt: row.receipt })}>回退此项</button>
          </div>}
        </article>)}
  </section>
}

type View = { profile: Profile; action: 'edit' | 'merge' | 'review' }

export function Recipes({ app }: { app: App }) {
  const { allowed, preview } = useAccess(app)
  const [choice, choose] = useState('')
  const [view, show] = useState<View>()
  const result = useParsed(app, 'projects.list', list)
  if (result.failed) return <Notice>无法核对项目目录，请检查工作区和授权。</Notice>
  if (!result.data) return <Pending />
  const { global, profiles, workspaces } = result.data
  const profile = profiles.find(row => (row.workspace ?? '') === choice) ?? {
    workspace: choice || undefined, revision: 0, inherit: !!choice, changed: false, items: [],
  }
  const close = () => show(undefined)
  return <>
    <section className="panel grid gap-3 p-4" aria-label="项目组合">
      <label className="field">工作区范围<select value={choice} disabled={!!view} onChange={e => choose(e.target.value)}>
        <option value="">应用全局</option>
        {workspaces.map(key => <option key={key} value={key}>{key}</option>)}
      </select></label>
      {!workspaces.length && <small>当前管理员尚无已创建的工作区。可先到「受管实例」创建实例。</small>}
      <small>{profile.revision ? '修订 ' + profile.revision : '尚未保存组合'}{profile.inherit && ' · 继承全局组合'}</small>
      {profile.changed && <Notice>目录身份已改变，请核实后先移除旧组合。</Notice>}
      {profile.items.map(row => <div key={row.kind + row.id}>{labels[row.kind]} · {row.id} · 修订 {row.revision}</div>)}
      {!view && <div className="flex flex-wrap gap-2">
        <button className="btn" disabled={!allowed('projects.save') || profile.changed}
          onClick={() => show({ profile, action: 'edit' })}>{profile.revision ? '编辑组合' : '新建组合'}</button>
        <button className="btn" disabled={!allowed('projects.import') || profile.changed}
          onClick={() => show({ profile, action: 'merge' })}>导入引用包</button>
        {!!profile.revision && <>
          <button className="btn" disabled={profile.changed} onClick={() => show({ profile, action: 'review' })}>核对组合</button>
          <button className="btn" disabled={!allowed('projects.remove')}
            onClick={() => void preview('projects.remove', { app, ...pin(profile, global) })}>删除组合</button>
        </>}
      </div>}
    </section>
    {view && (view.action === 'review' ?
      <Review app={app} profile={view.profile} global={global} close={close} /> :
      <Composition app={app} profile={view.profile} global={global} merge={view.action === 'merge'} close={close} />)}
    <History app={app} />
  </>
}
