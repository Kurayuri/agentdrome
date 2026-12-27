import { useState } from 'react'
import { Search } from 'lucide-react'
import { appName, findAction } from './contracts'
import { useDashboard, useRead } from './dashboard'
import type { Directory } from './ProviderTools'
import { DataState, Table, time } from './ui'

type Model = {
  provider_id: string
  provider_name: string
  app: string
  name: string
  alias?: string
  model_id: string
  protocol: string
  capabilities: string[]
  input_limit?: number
  output_limit?: number
  configured: boolean
  checked_at?: number
}
type Results = {
  models: Model[]
  groups: { name: string; total: number }[]
  total: number
  has_more: boolean
}

const limit = 20

export function ModelDirectory({ items, people }: Directory) {
  const { actions, launch } = useDashboard()
  const [filter, setFilter] = useState({ provider_id: '', query: '' })
  const [offset, setOffset] = useState(0)
  const selected = items.find((p) => p.id === filter.provider_id)
  const input = filter.provider_id ? filter : { query: filter.query }
  const catalog = useRead<Results>('model.list', { ...input, limit, offset })
  const rows = catalog.data?.models ?? []
  const sizes = new Map(catalog.data?.groups.map((group) => [group.name, group.total]))
  const alias = findAction(actions, 'model.alias')
  const requests = ['provider.probe', 'model.discover'].map((id) => findAction(actions, id))
  const ready = selected && !selected.assigned && selected.protocol !== 'native' &&
    people.some((a) => a.id === selected.account_id && a.status === 'ready')
  return (
    <>
      <form className="toolbar px-5 pb-3" onSubmit={(e) => {
        e.preventDefault()
        const data = new FormData(e.currentTarget)
        setFilter({ ...filter, query: String(data.get('query') ?? '').trim() })
        setOffset(0)
      }}>
        <select aria-label="模型供应商" value={selected?.id ?? ''} onChange={(e) => {
          setFilter({ ...filter, provider_id: e.target.value })
          setOffset(0)
        }}>
          <option value="">全部供应商</option>
          {items.map((p) => <option key={p.id} value={p.id}>{appName(p.app)} · {p.name}</option>)}
        </select>
        <label className="filter">
          <Search size={15} />
          <input type="search" name="query" aria-label="查找模型" placeholder="模型、别名、协议或供应商"
            maxLength={256} />
        </label>
        <button className="btn small">查询</button>
        {requests.map((action) => action && (
          <button className="btn small" type="button" key={action.capability.id} disabled={!ready}
            onClick={() => selected && launch({ action, fixed: true, input: { provider_id: selected.id } })}>
            {action.capability.id === 'provider.probe' ? '检查连通性' : '发现模型'}
          </button>
        ))}
      </form>
      <p className="panel-note">
        本页只读本地目录。同名模型仅用于归类，不会自动切换供应商。
        {requests.some(Boolean) && '请选择已授权的本机 API 供应商，确认后向其查询模型列表。'}
      </p>
      <DataState query={catalog} empty={!rows.length ? '没有匹配的模型' : ''}>
        <Table columns={['目录名与上游 ID', '供应商与协议', '上游能力', '来源', '别名']}>
          {rows.map((m) => {
            const count = sizes.get(m.name) ?? 1
            return (
              <tr key={JSON.stringify([m.provider_id, m.model_id])}>
                <td><span className="stack">
                  <strong>{m.name}</strong>
                  {m.alias && <small>{m.model_id}</small>}
                  {count > 1 && <small>{count} 条同名记录</small>}
                </span></td>
                <td><span className="stack">{m.provider_name}<small>{appName(m.app)} · {m.protocol}</small></span></td>
                <td><span className="stack">
                  {m.capabilities.join(' · ') || '未声明'}
                  {m.input_limit && <small>输入上限 {m.input_limit}</small>}
                  {m.output_limit && <small>输出上限 {m.output_limit}</small>}
                </span></td>
                <td><span className="stack">
                  {m.configured ? '当前配置' : '已发现'}
                  {m.checked_at && <small>{time(m.checked_at)}</small>}
                </span></td>
                <td>{alias && (
                  <form className="flex flex-wrap items-center gap-2" onSubmit={(e) => {
                    e.preventDefault()
                    const value = String(new FormData(e.currentTarget).get('alias') ?? '').trim()
                    launch({ action: alias, fixed: true, input: {
                      provider_id: m.provider_id, model_id: m.model_id, alias: value,
                    } })
                  }}>
                    <input name="alias" key={m.alias ?? ''} aria-label={m.provider_name + ' ' + m.model_id + ' 别名'}
                      defaultValue={m.alias} placeholder="留空还原" maxLength={96} className="w-32" />
                    <button className="link">保存别名</button>
                  </form>
                )}</td>
              </tr>
            )
          })}
        </Table>
      </DataState>
      <div className="pages">
        <small>共 {catalog.data?.total ?? 0} 条</small>
        <button className="btn small" disabled={!offset}
          onClick={() => setOffset(Math.max(0, offset - limit))}>上一页</button>
        <button className="btn small" disabled={!catalog.data?.has_more}
          onClick={() => setOffset(offset + limit)}>下一页</button>
      </div>
    </>
  )
}
