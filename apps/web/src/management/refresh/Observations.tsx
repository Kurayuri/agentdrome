import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { type Fields, record } from '../../contracts'
import { useDashboard } from '../../dashboard'
import { QuotaValue } from '../../QuotaPanel'
import type { Metric, TargetRef } from '../../quota'
import { Badge, Empty, Notice, Pending, Table, time, translate } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Evidence } from './Targets'

interface Sample {
  app: string
  node: string
  at: number
  provider: string
  status: string
  target_v2?: TargetRef
  last_success_at?: number
  metrics: Metric[]
}

interface Page {
  app: string
  source: string
  items: Sample[]
  has_more: boolean
  total: number | null
  offset: number
}

function Metrics({ items }: { items: Metric[] }) {
  if (!items.length) return <small>读数未知</small>
  return <div className="grid min-w-0 gap-2">
    {items.map((metric, i) => <QuotaValue metric={metric} key={metric.key ?? i} />)}
  </div>
}

export interface Result {
  action: string
  value: Fields
}

export function Receipt({ receipt: { action, value } }: { receipt: Result }) {
  const counts = record(value.counts) ? value.counts : {}
  const quantity = (key: string) => typeof counts[key] === 'number' ? counts[key] : '未知'
  return (
    <section className="grid min-w-0 gap-2 rounded-xl border border-slate-200 p-4" aria-label="本次回执" role="status">
      <strong>{action === 'refresh.query' ? '单次查询结果 · 未入账' : '本次回执'} <Badge status={String(value.status)} /></strong>
      {action === 'refresh.query' && Array.isArray(value.metrics) && (
        <>
          <small>{time(Number(value.at))} · {String(value.provider)}</small>
          {record(value.target_v2) && typeof value.target_v2.revision === 'string'
            && <Evidence target={value.target_v2 as unknown as TargetRef} />}
          <Metrics items={value.metrics} />
        </>
      )}
      {action === 'refresh.record' && Array.isArray(value.results) && value.results.filter(record).map(row => (
        <div key={String(row.id)} className="flex flex-wrap items-center gap-2 text-sm">
          <span>{String(row.id)}</span>
          <Badge status={String(row.status)} />
          <span>{row.recorded ? '已入账' : row.status === 'replayed' ? '暂存已补记' : '本次未入账'}</span>
          {typeof row.retry_at === 'number' && <span>可重试于 {time(row.retry_at)}</span>}
        </div>
      ))}
      {value.lane === 'usage' && <small>本次处理 {quantity('records')} 条 · 冲突 {quantity('conflicts')} 条
        {counts.has_more ? ' · 仍有待采集用量' : ''}</small>}
      {value.lane === 'quota' && <small>本次处理 {quantity('observations')} 条观测 · 冲突 {quantity('conflicts')} 条</small>}
      {typeof value.pending === 'number' && <small>当前待传 {value.pending}</small>}
    </section>
  )
}

const states = ['ok', 'auth_expired', 'unavailable', 'binding_missing', 'binding_changed', 'rate_limited',
  'timeout', 'unverified', 'unsupported', 'invalid_response', 'upstream_error', 'hub_only']

export function Observations({ app, history, setHistory }: {
  app: string
  history: boolean
  setHistory: (value: boolean) => void
}) {
  const { local, node, query, scopes } = useControl()
  const { nodes } = useDashboard()
  const [source, changeSource] = useState(node.id)
  const [filter, apply] = useState<Fields>({})
  const [offsets, page] = useState([0])
  const offset = offsets[offsets.length - 1]
  const data = useQuery({
    queryKey: ['management', local.id, node.id, 'refresh.status', app, scopes, source, filter, history, offset],
    queryFn: async ({ signal }) => {
      const result = await query<Page>('refresh.status', { app, source, history, offset, ...filter }, signal)
      if (result?.app !== app || result.source !== source || result.offset !== offset
        || typeof result.has_more !== 'boolean' || !Array.isArray(result.items)
        || !result.items.every(row => row.node === source && row.app === app
          && typeof row.status === 'string' && Array.isArray(row.metrics)
          && (history && !row.target_v2 || typeof row.target_v2?.revision === 'string')))
        throw new Error('观测信息不完整')
      return result
    },
    refetchOnWindowFocus: false, retry: false, staleTime: 0, gcTime: 0,
  })
  const entries = data.data?.items
  return (
    <section className="grid min-w-0 gap-3 border-t border-slate-200 pt-4" aria-label="配额观测">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <strong>配额观测</strong>
        <div className="tabs">
          <button aria-pressed={!history} onClick={() => { setHistory(false); page([0]) }}>目标状态</button>
          <button aria-pressed={history} onClick={() => { setHistory(true); page([0]) }}>观测历史</button>
        </div>
      </div>
      <small>本机账本 {node.name} · {history ? '按采样时间排列，包含无稳定绑定的读数。' :
        '仅比较同一绑定的观测。最近查询失败时会保留上次成功读数。'}</small>
      {node.role === 'hub' && node.id === local.id &&
        <label className="field">账本来源
          <select value={source} onChange={e => { changeSource(e.target.value); page([0]); apply({}) }}>
            {[node, ...nodes.filter(n => n.id !== node.id)].map(n =>
              <option key={n.id} value={n.id}>{n.name} · {n.id.slice(0, 8)}</option>)}
          </select>
        </label>}
      <small className="[overflow-wrap:anywhere]">来源节点 {source}</small>
      <form key={source} className="flex flex-wrap items-end gap-2" onSubmit={event => {
        event.preventDefault()
        const fields = new FormData(event.currentTarget)
        const query: Fields = {}
        for (const key of ['target_id', 'provider', 'account_ref', 'status']) {
          const value = String(fields.get(key) || '').trim()
          if (value) query[key] = value
        }
        apply(query)
        page([0])
      }}>
        <label className="field min-w-0 flex-1">目标 ID<input name="target_id" maxLength={256} /></label>
        <label className="field min-w-0 flex-1">供应商<input name="provider" maxLength={256} /></label>
        <label className="field min-w-0 flex-1">账号引用<input name="account_ref" maxLength={256} /></label>
        <label className="field">状态<select name="status"><option value="">全部</option>
          {states.map(s => <option key={s} value={s}>{translate(s)}</option>)}
        </select></label>
        <button className="btn">筛选</button>
        <button type="reset" className="btn" onClick={() => { apply({}); page([0]) }}>清除</button>
      </form>
      {data.error ? <Notice>{managementError(data.error)} 无法回读配额记录。</Notice> :
        !entries ? <Pending /> : !entries.length ? <Empty title={history ? '暂无配额历史' : '暂无已绑定的配额观测'} /> :
          <Table columns={['目标', history ? '采样时间与结果' : '最近查询', history ? '当次读数' : '最近成功读数']}>
            {entries.map((item, index) => (
              <tr key={offset + index}>
                <td>{item.target_v2 ? <><strong>{item.target_v2.id}</strong><Evidence target={item.target_v2} /></> :
                  <span>{item.provider} · 未绑定</span>}</td>
                <td>{time(item.at)} <Badge status={item.status} /></td>
                <td>{!history && item.last_success_at != null && <small>{time(item.last_success_at)}</small>}
                  <Metrics items={item.metrics} /></td>
              </tr>
            ))}
          </Table>}
      {(offset || data.data?.has_more) ? (
        <div className="flex flex-wrap items-center justify-end gap-3">
          <button className="btn" disabled={!offset} onClick={() => page(offsets.slice(0, -1))}>上一页</button>
          <small>第 {offsets.length} 页</small>
          <button className="btn" disabled={!data.data?.has_more || !entries?.length}
            onClick={() => page([...offsets, offset + (entries?.length ?? 0)])}>下一页</button>
        </div>
      ) : null}
    </section>
  )
}
