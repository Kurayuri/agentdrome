import { useState } from 'react'
import { Empty, Notice, Pending, time } from '../../ui'
import { Gate, useReport } from '../catalog/shared'
import { useAccess, usePresets, type App, type Directory, type SaveNotice } from './data'

interface Binding { provider_id: string; revision: number }
interface Backup {
  id: string
  at: number
  scope: 'managed_cli' | 'new_threads'
  selection_matches: boolean
  selection: { before: Binding | null; after: Binding | null }
}
interface Native { id: string; revision: number; name: string; model: string; account_id: string; protocol: string }
interface State { active: Binding | null; backups: Backup[]; native: Native[] }
interface Account { id: string; revision: number; name: string; bound: boolean }
interface Props { app: App; data: Directory; note: SaveNotice }

function Register({ app, accounts, note }: { app: App; accounts: Account[]; note: SaveNotice }) {
  const { preview } = useAccess(app)
  const presets = usePresets(app)
  const [name, rename] = useState('')
  const [model, edit] = useState('')
  const [id, choose] = useState('')
  const bound = accounts.filter(a => a.bound)
  const account = bound.find(a => a.id === id)
  const preset = presets.data?.presets.find(item => item.protocol === 'native')
  if (!bound.length) return <small>登记订阅供应商前，请在“官方登录”中核实目标账号。</small>
  return <article aria-label="登记订阅" className="grid min-w-0 gap-3 rounded-xl border border-slate-200 p-4 sm:grid-cols-2">
    <div className="flex flex-wrap items-center gap-3 sm:col-span-2">
      <strong>登记订阅供应商</strong>
      {preset && <button className="btn small" onClick={() => rename(preset.name)}>套用 {preset.name}</button>}
    </div>
    <label className="field sm:col-span-2">已核实的订阅账号
      <select value={account?.id ?? ''} onChange={event => choose(event.target.value)}>
        <option value="">选择账号</option>
        {bound.map(item => <option key={item.id} value={item.id}>{item.name} · 修订 {item.revision}</option>)}
      </select>
    </label>
    <label className="field">订阅名称<input maxLength={128} value={name} onChange={event => rename(event.target.value)} /></label>
    <label className="field">订阅模型<input maxLength={256} value={model} onChange={event => edit(event.target.value)} /></label>
    <div><button className="btn" disabled={!account || !name.trim() || !model.trim()}
      onClick={() => account && void preview('exchange.native', { app, account_id: account.id, account_revision: account.revision,
        name: name.trim(), model: model.trim() }, () => {
        note('已登记订阅供应商，尚未启用。')
        rename('')
        edit('')
      })}>预演登记订阅</button></div>
  </article>
}

function History({ app, data, note }: Props) {
  const { allowed, preview, node, local } = useAccess(app)
  const result = useReport<State>(app, 'exchange.selection')
  const login = useReport<{ accounts: Account[] }>(app, 'login.list', {}, app === 'codex')
  if (!allowed('exchange.selection')) return <Empty title="未获查看原生默认选择的授权" />
  if (result?.failed) return <Notice>未能读取目标的受管选择或备份，请刷新后重试。</Notice>
  if (!result?.data) return <Pending />
  const { active, native, backups } = result.data
  const items = [...native, ...data.providers.filter(p => p.protocol === (app === 'codex' ? 'responses' : 'gemini'))]
  function describe(value: Binding | null) {
    if (!value) return '无选择'
    const row = items.find(item => item.id === value.provider_id)
    return (row?.name ?? value.provider_id) + ' · 修订 ' + value.revision
  }
  return <>
    <div className="stack">
      <strong>受管 CLI · {describe(active)}</strong>
      <small>只影响之后的启动，独立受管实例和已有会话保持原路由。</small>
      {app === 'codex' && <small>Responses 会改写运行中默认客户端的新会话配置并清除 CLI 选择。撤销该配置请回退对应备份。</small>}
      {active && <div><button className="btn" disabled={!allowed('exchange.deactivate')}
        onClick={() => void preview('exchange.deactivate', { app }, () => note('已清除受管 CLI 选择。'))}>清除受管 CLI 选择</button></div>}
    </div>
    {items.map(item => {
      const subscription = item.protocol === 'native'
      const available = subscription ? login?.data?.accounts.some(a => a.bound && a.id === item.account_id)
        : data.accounts.some(a => a.id === item.account_id && a.status === 'ready' &&
          (local.id === node.id || (a.protocol === item.protocol && 'base_url' in item && a.base_url === item.base_url)))
      const target = { app, id: item.id, revision: item.revision }
      return <article aria-label={item.name} className="grid min-w-0 gap-2 rounded-xl border border-slate-200 p-4" key={item.id}>
        <strong>{item.name} · {item.model} · 修订 {item.revision}</strong>
        <small>{subscription ? '订阅账号' : item.protocol}{!available && ' · 需重新核实账号与目的地'}</small>
        <div className="flex flex-wrap items-center gap-2">
          <button className="btn" disabled={!available || !allowed('exchange.activate')}
            onClick={() => void preview('exchange.activate', target, () => note('已核实默认配置并生成回退备份。'))}>
            {item.protocol === 'responses' ? '设为新会话默认' : '设为受管 CLI 默认'}
          </button>
          {subscription && <button className="link danger" disabled={active?.provider_id === item.id || !allowed('exchange.remove')}
            onClick={() => void preview('exchange.remove', target, () => note('已移除供应商，账号仍保留。'))}>移除订阅供应商</button>}
        </div>
      </article>
    })}
    {app === 'codex' && login?.data && allowed('exchange.native') &&
      <Register app={app} accounts={login.data.accounts} note={note} />}
    <section aria-label="默认选择备份" className="grid gap-3">
      <strong>默认选择备份</strong>
      <small>展示最近 100 项中当前操作者可用的记录。核准前在目标重新检查选择、账号和配置是否匹配。</small>
      {!backups.length && <small>暂无可用备份</small>}
      {backups.map(b => <div key={b.id} className="flex flex-wrap items-center justify-between gap-2">
        <div className="stack">
          <strong>{time(b.at)} · {b.scope === 'new_threads' ? '新会话配置' : '受管 CLI'} · {b.id.slice(0, 8)}</strong>
          <small>受管 CLI 变更前为 {describe(b.selection.before)}，变更后为 {describe(b.selection.after)}</small>
        </div>
        <button className="btn small" disabled={!allowed('exchange.rollback') || !b.selection_matches}
          onClick={() => void preview('exchange.rollback', { app, id: b.id },
            () => note('已核实回退结果，并保留回退前的备份。'))}>预演回退选择</button>
      </div>)}
    </section>
  </>
}

export function Selection(props: Props) {
  return <Gate><History {...props} /></Gate>
}
