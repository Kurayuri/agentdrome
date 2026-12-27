import { useState } from 'react'
import { Notice, Pending } from '../../../ui'
import { useAccess, useReport, type App } from '../shared'
import { status, templates, useParsed, useShared, type Template } from './model'

type Form = { item?: Template; install: boolean }

function Edit({ app, form: { item, install }, close }: { app: App; form: Form; close(): void }) {
  const { preview } = useAccess(app)
  const text = useReport<{ content: string; revision: number }>(app, 'projects.resources_get',
    { id: item?.id }, !!item && !install)
  if (item && !install) {
    if (text?.failed || text?.data && text.data.revision !== item.revision)
      return <Notice>模板已变化，请收起编辑器后重新核对。</Notice>
    if (!text?.data) return <Pending />
  }
  return <form className="panel grid gap-3 p-4" autoComplete="off" aria-label="模板编辑器" onSubmit={event => {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    const args = { app, id: data.get('id'), revision: item?.revision ?? 0, kind: item?.kind ?? data.get('kind'), version: data.get('version') }
    if (install) {
      const sha256 = data.get('sha256')
      void preview('projects.resources_install', { ...args, source: data.get('source'), ...sha256 ? { sha256 } : {} }, close)
    } else void preview('projects.resources_save', { ...args, content: data.get('content') }, close)
  }}>
    <h3>{install ? '安装已暂存的模板' : '编辑共享模板'}</h3>
    <div className="grid gap-3 md:grid-cols-3">
      <label className="field">模板 ID<input name="id" defaultValue={item?.id} required readOnly={!!item}
        pattern="[a-z0-9]+(-[a-z0-9]+)*" maxLength={64} placeholder="review-guide" /></label>
      <label className="field">种类<select name="kind" defaultValue={item?.kind ?? 'prompt'} disabled={!!item}>
        <option value="prompt">提示词</option><option value="skill">技能</option>
      </select></label>
      <label className="field">版本号<input name="version" defaultValue={item?.version ?? '1.0.0'} required maxLength={64} /></label>
    </div>
    {install ? <>
      <label className="field">本机来源目录名<input name="source" defaultValue="local" required maxLength={64} /></label>
      <label className="field">来源文件 SHA-256（非 local 必填）<input name="sha256" pattern="[0-9a-f]{64}" /></label>
      <small>仅读取目标程序的专用导入目录，不接受文件路径或下载链接。</small>
    </> : <>
      <label className="field">Markdown 正文
        <textarea name="content" defaultValue={text?.data?.content} rows={7} required maxLength={32768} spellCheck={false} />
      </label>
      <small>只写入可交付给客户端的内容。技能正文须含名称与描述，名称与模板 ID 一致。修改已保存的内容需提高版本号。</small>
    </>}
    <div className="flex gap-2">
      <button className="btn primary">{install ? '预演安装' : '预演模板变更'}</button>
      <button type="button" className="btn" onClick={close}>放弃编辑</button>
    </div>
  </form>
}

function Check({ app, item }: { app: App; item: Template }) {
  const result = useReport<{ status: string; network: boolean; installed: { revision: number } }>(app, 'projects.resources_check', { id: item.id })
  const source: Record<string, string> = { editor: '来自编辑器', current: '来源一致', changed: '来源已变更', missing: '来源不存在' }
  if (result?.failed || result?.data && (result.data.network || result.data.installed.revision !== item.revision))
    return <Notice>来源或修订不一致，请重新核对。</Notice>
  if (!result?.data) return <Pending />
  return <small role="status">{source[result.data.status] ?? '暂时无法核实来源'} · 未联网</small>
}

export function Templates({ app }: { app: App }) {
  const { allowed, preview } = useAccess(app)
  const shared = useShared(app)
  const read = allowed('projects.resources_get')
  const edit = shared && read && allowed('projects.resources_save')
  const result = useParsed(app, 'projects.resources_list', templates)
  const [form, open] = useState<Form>()
  const [checked, check] = useState('')
  if (result.failed) return <Notice>无法核实模板目录。</Notice>
  if (!result.data) return <Pending />
  const { recovery, items } = result.data
  if (recovery) return <section className="panel grid gap-3 p-4">
    <Notice>{recovery.app} 的 {recovery.id} 上次发布中断，请在对应应用复核后继续。</Notice>
    {recovery.app === app && allowed('projects.resources_recover') && <div className="flex flex-wrap gap-2">
      <button className="btn" onClick={() => void preview('projects.resources_recover', { app, keep_files: false })}>核对中断发布</button>
      <button className="btn" onClick={() => void preview('projects.resources_recover', { app, keep_files: true })}>保留文件并放弃托管</button>
    </div>}
  </section>
  return <>
    <div className="flex flex-wrap gap-2">
      <button className="btn" disabled={!edit || !!form} onClick={() => open({ install: false })}>新建模板</button>
      <button className="btn" disabled={!edit || !!form} onClick={() => open({ install: true })}>导入本机模板</button>
      {form && <button className="btn" onClick={() => open(undefined)}>收起编辑器</button>}
    </div>
    {form && <Edit app={app} form={form} close={() => open(undefined)} />}
    {!items.length && <small>尚未保存技能或提示词。</small>}
    {items.map(item => {
      const pin = { app, id: item.id, revision: item.revision }
      const conflict = ['conflict','modified','missing','unavailable'].includes(item.status)
      const apply = read && !conflict && allowed('projects.resources_set')
      return <article key={item.id} className="panel grid gap-2 p-4" aria-label={item.id}>
        <strong>{item.id} · {item.kind === 'skill' ? '技能' : '提示词'} · {item.version}</strong>
        <small>修订 {item.revision} · {status[item.status] ?? '待核对'} · {item.apps.join('、') || '没有已启用的应用'}</small>
        <div className="flex flex-wrap gap-2">
          <button className="btn small" onClick={() => check(checked === item.id ? '' : item.id)}>检查来源</button>
          <button className="btn small" disabled={!edit || !!form} onClick={() => open({ item, install: false })}>编辑模板</button>
          <button className="btn small" disabled={!edit || !!form} onClick={() => open({ item, install: true })}>导入新版本</button>
          {(!item.enabled || item.status === 'outdated') && <button className="btn small" disabled={!apply}
            onClick={() => void preview('projects.resources_set', { ...pin, enabled: true })}>{item.enabled ? '更新发布' : '启用模板'}</button>}
          {item.enabled && <button className="btn small" disabled={!apply}
            onClick={() => void preview('projects.resources_set', { ...pin, enabled: false })}>停用模板</button>}
          {item.receipt && <button className="btn small" disabled={!apply}
            onClick={() => void preview('projects.resources_rollback', { app, id: item.id, receipt: item.receipt })}>回退发布</button>}
          {(item.enabled || item.receipt) && <button className="btn small" disabled={!allowed('projects.resources_detach')}
            onClick={() => void preview('projects.resources_detach', pin)}>解除托管</button>}
          {!item.apps.length && <button className="btn small" disabled={!shared || !allowed('projects.resources_remove')}
            onClick={() => void preview('projects.resources_remove', pin)}>移除模板</button>}
        </div>
        {checked === item.id && <Check app={app} item={item} />}
      </article>
    })}
  </>
}
