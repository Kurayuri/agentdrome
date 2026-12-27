import { useState } from 'react'
import { Plus, X } from 'lucide-react'
import type { Provider } from '../../Accounts'
import { stageTitle } from '../../proxy/filterPlan'
import {
  comparisonRows, compatible, emptyRow, initialRows, pinned, pinnedFilters, validWeight,
  type Choice, type Row, type Status,
} from '../../proxy/routes'
import { Notice, Pending, time, translate } from '../../ui'
import { managementError } from '../review'
import { useAccess, useRoute, type App, type Directory, type SaveNotice } from './data'
import { Launch } from './Launch'
import { Reapproval } from './Reapproval'

function Active({ status }: { status: Status }) {
  const { app, route, ready } = status
  const { preview, allowed } = useAccess(app === 'agy' ? app : 'codex')
  if (!route) return <small>尚未启用代理。普通启动使用受管账号的原配置。</small>
  const filters = pinnedFilters(route)
  return (
    <div className="grid min-w-0 gap-2 rounded-xl bg-slate-50 p-4" aria-label="已核准的路由">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <strong>{ready ? '代理已就绪' : '代理已暂停，需重新核对'} · {route.model}</strong>
        <button className="btn small" disabled={!allowed('providers.disable')}
          onClick={() => void preview('providers.disable', { app, generation: route.generation })}>停用代理</button>
      </div>
      {pinned(route).map(({ route: r, weight }, index) =>
        <div className="stack" key={r.provider_id}>
          <strong>{index ? '备选 ' + index : '主供应商'} · {r.name} · 修订 {r.provider_revision}</strong>
          <small>{translate(r.protocol)} · {r.base_url} · 账号修订 {r.account_revision}
            {route.routing && ' · 权重 ' + weight}</small>
        </div>)}
      <small>收发正文的协议插件 · {route.adapter.id} · {route.adapter.version}</small>
      <small>策略 · {route.routing?.selector.id ?? '固定供应商'} ·
        {route.routing?.allow_retry ? ' 已允许有限重试，Web 暂不支持启动此类路由' : ' 失败不会自动重发'}</small>
      {filters?.map(f => <small key={f.stage}>正文处理 · {stageTitle[f.stage]} · {f.id} · {f.version}</small>)}
      {status.message && <small>{status.message}</small>}
    </div>
  )
}

function Editor({ app, status, options, preferred }: {
  app: App; status: Status; options: Provider[]; preferred: string
}) {
  const { preview, allowed, query } = useAccess(app)
  const route = status.route
  const [rows, update] = useState<Row[]>(() =>
    preferred && preferred !== route?.provider_id ? [{ provider_id: preferred, weight: '1' }] : initialRows(route))
  const [result, show] = useState<ReturnType<typeof comparisonRows>>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const provider = options.find(p => p.id === rows[0].provider_id)
  const configured = pinned(route)
  const ids = new Set(rows.map(row => row.provider_id))
  const choices = rows.flatMap<Choice>(({ provider_id, weight }) => {
    const p = options.find(item => item.id === provider_id)
    return p && compatible(provider, p) && validWeight(Number(weight)) ? [{ provider: p, weight: Number(weight) }] : []
  })
  const valid = choices.length === rows.length && ids.size === rows.length
  const current = status.ready && valid && configured.length === rows.length && !route?.routing?.allow_retry &&
    configured.every(({ route: r, weight }, i) => r.provider_id === choices[i].provider.id &&
      r.provider_revision === choices[i].provider.revision && weight === choices[i].weight)
  const input = { app, generation: route?.generation, candidates: choices.map(({ provider: p, weight }) =>
    ({ id: p.id, revision: p.revision, weight })) }
  function change(next: Row[]) {
    update(next.length === 1 ? [{ ...next[0], weight: '1' }] : next)
    show(undefined)
    setError('')
  }
  function edit(index: number, patch: Partial<Row>) {
    change(rows.map((row, i) => i === index ? { ...row, ...patch } : row))
  }
  async function compare() {
    setBusy(true)
    show(undefined)
    setError('')
    try {
      const value = await query('providers.compare', input)
      show(comparisonRows(value, choices))
    } catch (failure) {
      setError(managementError(failure))
    } finally {
      setBusy(false)
    }
  }
  if (pinnedFilters(route)?.length) return <Reapproval status={status} />
  if (!allowed('providers.configure')) return <small>当前只能查看代理设置。</small>
  if (!options.length) return <small>请先到供应商目录登记就绪的本机 API 账号和供应商。</small>
  return (
    <fieldset className="grid min-w-0 gap-3" disabled={busy}>
      <legend className="mb-2 font-medium">{route ? '重新核准路由' : '选择代理路由'}</legend>
      {rows.map((row, index) => (
        <div className="flex min-w-0 flex-wrap items-end gap-2" key={index}>
          <label className="field min-w-0 flex-1">
            {index ? '备选供应商 ' + index : '主供应商与模型'}
            <select value={row.provider_id} onChange={e => index
              ? edit(index, { provider_id: e.target.value }) : change([{ provider_id: e.target.value, weight: '1' }])}>
              <option value="">请选择</option>
              {options.filter(p => !index || compatible(provider, p)).map(p => (
                <option value={p.id} key={p.id} disabled={index > 0 && ids.has(p.id) && p.id !== row.provider_id}>
                  {p.name} · {p.model} · {p.protocol} · 修订 {p.revision}
                </option>
              ))}
            </select>
          </label>
          {rows.length > 1 && <label className="field w-20">权重
            <input type="number" min="1" max="1000" value={row.weight}
              onChange={e => edit(index, { weight: e.target.value })} />
          </label>}
          {index > 0 && <button className="btn" aria-label={'移除备选 ' + index}
            onClick={() => change(rows.filter((_, i) => index !== i))}><X size={15} /></button>}
        </div>
      ))}
      <small>仅可添加同协议、同模型的备选。多供应商沿用「插件与套件」中已绑定的路由策略。启用或重新核准会使旧代理授权失效。</small>
      <div className="flex flex-wrap gap-2">
        <button className="btn small" disabled={!valid || rows.length >= 8 ||
            !options.some(p => compatible(provider, p) && !ids.has(p.id))}
          onClick={() => change([...rows, emptyRow()])}><Plus size={14} />添加备选</button>
        <button className="btn small" disabled={!valid || !allowed('providers.compare')}
          onClick={() => void compare()}>离线比较策略</button>
        <button className="btn primary ml-auto" disabled={!valid || current}
          onClick={() => void preview('providers.configure', input)}>{route ? '预览更新路由' : '预览启用代理'}</button>
      </div>
      {error && <Notice>{error}</Notice>}
      {result && <div className="stack" role="status"><strong>离线比较 · 未发送请求</strong>
        {result.map(report => <small key={report.policy}>{report.policy} · {
          report.ranked.map(item => item.name).join(' → ') || report.reason}</small>)}
      </div>}
    </fieldset>
  )
}

export function Routing({ app, data, preferred, note }: {
  app: App; data: Directory; preferred: string; note: SaveNotice
}) {
  const status = useRoute(app)
  if (status.error) return <Notice>{managementError(status.error)}</Notice>
  if (!status.data) return <Pending />
  const options = data.providers.filter(p => data.accounts.some(a => a.id === p.account_id && a.status === 'ready'))
  const route = status.data.route
  return (
    <>
      <small>路由读取于 {time(status.dataUpdatedAt / 1000)} · 普通启动不使用代理。只有明确选择按次启动的进程会接入。</small>
      <Active status={status.data} />
      <Editor key={route?.generation ?? 'new'} app={app} status={status.data} options={options} preferred={preferred} />
      {route && status.data.ready && <Launch key={route.generation} app={app} route={route} note={note} />}
    </>
  )
}
