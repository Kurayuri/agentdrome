import { useEffect, useRef, useState } from 'react'
import { Notice, Pending, translate } from '../../ui'
import { Assignments } from './Assignments'
import { Demo, demoApp } from './Demo'
import { Snapshots } from './Snapshots'
import { ReceiptGate, Target, toggle, useAccess, useReport, type App } from './shared'

type Account = {
  id: string
  name: string
  revision: number
  kind: 'native' | 'api_key'
  status: string
  group?: string
  tags?: string[]
  editable: boolean
}
type Row = { account_id: string; verified: boolean; eligible?: boolean; status: string; remaining_percent?: number }
type Report = { results?: Row[]; candidates?: Row[]; policy?: string; recommended_account_id?: string; network: false; automatic: false }

function Edit({ app, row, close }: { app: App; row: Account; close(): void }) {
  const { preview } = useAccess(app)
  return <form className="grid gap-2" autoComplete="off" onSubmit={event => {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    const tags = String(form.get('tags')).split(/[,，\n]/).map(s => s.trim()).filter(Boolean)
    void preview('accounts.edit', { app, id: row.id, revision: row.revision,
      name: form.get('name'), group: form.get('group'), tags }, close)
  }}>
    <label className="field">账号名称<input name="name" required maxLength={128} defaultValue={row.name} /></label>
    <label className="field">账号分组<input name="group" maxLength={64} defaultValue={row.group} /></label>
    <label className="field">账号标签（逗号分隔）<input name="tags" defaultValue={row.tags?.join(', ')} /></label>
    <small>修订后原生账号需要重新核实。请先处理关联的受管实例。</small>
    <div className="flex gap-2"><button className="btn primary">预演资料变更</button>
      <button type="button" className="btn" onClick={close}>放弃编辑</button></div>
  </form>
}

function Directory({ app, accounts }: { app: App; accounts: Account[] }) {
  const { allowed, preview, query } = useAccess(app)
  const [editing, edit] = useState('')
  const [filter, search] = useState('')
  const [chosen, select] = useState<string[]>([])
  const [report, show] = useState<Report>()
  const [busy, wait] = useState(false)
  const [failed, fail] = useState(false)
  const [min, threshold] = useState(20)
  const [age, seconds] = useState(3600)
  const pending = useRef<AbortController | undefined>(undefined)
  useEffect(() => () => pending.current?.abort(), [])
  const items = accounts.filter(row => [row.name, row.id, row.group, ...(row.tags ?? [])]
    .some(text => text?.toLowerCase().includes(filter.trim().toLowerCase())))
  const native = accounts.filter(row => row.kind === 'native' && chosen.includes(row.id)).map(row => row.id)
  async function inspect(suggest: boolean) {
    const controller = new AbortController()
    pending.current = controller
    wait(true)
    fail(false)
    show(undefined)
    try {
      const data = await query<Report>(suggest ? 'accounts.suggest' : 'accounts.check', suggest ?
        { app, ids: native, min_remaining: min, max_age_seconds: age } : { app, ids: chosen }, controller.signal)
      if (data.network !== false || data.automatic !== false) throw new Error()
      if (!controller.signal.aborted) show(data)
    } catch { if (!controller.signal.aborted) fail(true) } finally {
      pending.current = undefined
      if (!controller.signal.aborted) wait(false)
    }
  }
  return <div className="grid gap-3">
    <p className="helper">登记原生账号请使用「官方登录」，本机密钥由「供应商与代理」保管。此处只维护目录。</p>
    <label className="field">筛选名称、分组或标签
      <input type="search" value={filter} onChange={event => search(event.target.value)} />
    </label>
    {!items.length && <small>没有匹配的账号。</small>}
    {items.map(row => <article key={row.id} aria-label={row.name} className="panel grid gap-2 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="check-field"><input type="checkbox" disabled={busy} checked={chosen.includes(row.id)}
          onChange={() => { select(toggle(chosen, row.id)); show(undefined) }} />{row.name}</label>
        <small>{row.kind === 'native' ? '本机原生账号' : '本机 API 账号'} · 修订 {row.revision}</small>
      </div>
      <small>{row.id} · {row.group || '未分组'} · {row.tags?.join('、') || '无标签'}</small>
      {editing === row.id ? <Edit app={app} row={row} close={() => edit('')} /> :
        <div className="flex gap-2">
          <button className="btn small" disabled={!allowed('accounts.edit') || !row.editable}
            onClick={() => edit(row.id)}>编辑资料</button>
          <button className="btn small" disabled={!allowed('accounts.remove') || !row.editable}
            onClick={() => void preview('accounts.remove', { app, id: row.id, revision: row.revision })}>移除登记</button>
        </div>}
    </article>)}
    <div className="panel grid gap-3 p-4">
      <h2>批量检查与选择建议</h2>
      <small>已选 {chosen.length} 个账号，其中 {native.length} 个原生账号。仅使用本地信息，不会刷新配额或切换登录。</small>
      <div className="flex items-end gap-2 flex-wrap">
        <button className="btn" disabled={busy || !allowed('accounts.check') || !chosen.length || chosen.length > 32}
          onClick={() => void inspect(false)}>批量检查</button>
        <label className="field">最低剩余额度（%）
          <input className="max-w-32" type="number" min="0" max="100" value={min}
            onChange={e => { threshold(Number(e.target.value)); show(undefined) }} /></label>
        <label className="field">最长记录年龄（秒）
          <input className="max-w-32" type="number" min="60" max="86400" value={age}
            onChange={e => { seconds(Number(e.target.value)); show(undefined) }} /></label>
        <button className="btn" disabled={busy || !allowed('accounts.suggest') || !native.length || native.length > 128}
          onClick={() => void inspect(true)}>获取选择建议</button>
      </div>
      {busy && <Pending />}
      {failed && <Notice>无法核实检查结果，请确认当前账号、插件绑定和授权。</Notice>}
      {report && <div className="grid gap-2" role="status">
        <strong>{report.policy ? '建议已生成 · ' + translate(report.policy) : '批量检查完成'} · 未切换账号</strong>
        {(report.results ?? report.candidates ?? []).map(item => <div key={item.account_id}>
          {accounts.find(a => a.id === item.account_id)?.name} · {translate(item.status)}
          {item.verified && ' · 已核实'}{item.remaining_percent !== undefined && ' · 剩余 ' + item.remaining_percent + '%'}
          {report.recommended_account_id === item.account_id && ' · 建议选择'}
        </div>)}
        {report.policy && !report.recommended_account_id && <small>没有符合当前策略的自动建议。</small>}
      </div>}
    </div>
  </div>
}

function DirectoryView({ app }: { app: App }) {
  const { allowed } = useAccess(app)
  const report = useReport<{ accounts: Account[] }>(app, 'accounts.list')
  const accounts = report?.data?.accounts
  if (!allowed('accounts.list')) return <Notice>目标未委托账号目录读取。</Notice>
  if (report?.failed) return <Notice>无法读取目标账号目录。</Notice>
  if (!accounts) return <Pending />
  return <Directory app={app} accounts={accounts} key={JSON.stringify(accounts.map(a => [a.id, a.revision]))} />
}

function Workspace({ app }: { app: App }) {
  const { node, local } = useAccess(app)
  const [tab, open] = useState('directory')
  return <ReceiptGate key={tab}>{report => <>
    <div className="tabs flex-wrap">
      <button aria-pressed={tab === 'directory'} onClick={() => open('directory')}>账号目录</button>
      {node.id === local.id && node.role === 'hub' && (
        <button aria-pressed={tab === 'assignments'} onClick={() => open('assignments')}>中心分配</button>
      )}
      <button aria-pressed={tab === 'import'} onClick={() => open('import')}>迁入目录</button>
    </div>
    {tab === 'assignments' ? <Assignments app={app} /> :
      tab === 'import' ? <Snapshots app={app} report={report} /> : <DirectoryView app={app} />}
  </>}</ReceiptGate>
}

export function Accounts() {
  const [app, choose] = useState<App>('codex')
  const { node, local, allowed } = useAccess(app)
  const demo = useAccess(demoApp).allowed('demo.info')
  const [open, select] = useState('')
  const active = demo && open === node.id
  const unavailable = node.id !== local.id && !allowed('accounts.list') && !allowed('catalog.upload')
  return <section className="grid min-w-0 gap-4" aria-label="账号与分配">
    <div className="flex flex-wrap items-end justify-between gap-3">
      {!active && <Target app={app} choose={choose} />}
      {demo && <button className="btn small" aria-pressed={active} onClick={() => select(active ? '' : node.id)}>
        {active ? '返回实际账号' : '委托演练'}
      </button>}
    </div>
    {active ? <Demo key={node.id} /> : unavailable ? <Notice>目标未委托此应用的账号目录读取或迁入权限。</Notice>
      : <Workspace app={app} key={node.id + ':' + app} />}
  </section>
}
