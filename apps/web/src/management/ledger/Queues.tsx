import { useState } from 'react'
import type { Fields } from '../../contracts'
import { Backlog, Replay, laneName, type Lane } from '../../Delivery'
import { observedAt, SourceNode } from '../../DeliverySources'
import { Pages } from '../../UsagePages'
import { Notice, Pending, Table } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { LedgerReview } from './LedgerReview'
import { granted, useLedger, type List } from './data'

interface Delivery extends List<Lane> {
  queue: { pending: number; paused: number; staged: number; quarantined: number }
  usage: { has_more?: boolean; remaining?: number; last_success?: number; deferred?: number; rescan_required?: boolean }
}

interface Conflict {
  id: number
  at: number
  lane: string
  position: number
  revision?: number
  observed_at?: number
}

function Conflicts({ app }: { app: string }) {
  const { allowed, scopes, preview } = useControl()
  const [offsets, page] = useState([0])
  const [receipt, show] = useState<Fields>()
  const result = useLedger<List<Conflict>>('ledger.conflicts', { app, after: offsets[offsets.length - 1] })
  const data = result.data
  const retry = allowed('ledger.retry') && granted(scopes, 'ledger.retry', app)
  if (result.error) return <Notice>{managementError(result.error)}</Notice>
  if (!data) return <Pending />
  const last = data.items.at(-1)
  return (
    <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-4" aria-label="隔离记录">
      <strong>隔离记录</strong>
      <small>隔离项须逐条核准。重试只处理原始记录，冲突未解除时保留隔离项，不会重新扫描或查询配额。</small>
      {!data.items.length ? <p className="helper">本页没有隔离记录。</p> :
        <Table columns={['隔离编号', '来源与位置', '修订', '观测时间', '隔离时间', '操作']}>
          {data.items.map(({ id, at, lane, position, revision, observed_at }) => (
            <tr key={id}>
              <td>#{id}</td><td>{laneName(lane)} · {position}</td><td>{revision ?? '—'}</td>
              <td>{observedAt(observed_at)}</td><td>{observedAt(at)}</td>
              <td><button className="btn" disabled={!retry || result.isFetching} onClick={() => {
                show(undefined)
                void preview('ledger.retry', { app, id, lane, position, at, generation: data.generation }, response => {
                  show(response)
                  page([0])
                })
              }}>重试入账</button></td>
            </tr>
          ))}
        </Table>}
      {(offsets.length > 1 || data.has_more) && <div className="flex justify-end gap-3">
        <button className="btn" disabled={offsets.length === 1} onClick={() => page(offsets.slice(0, -1))}>上一批</button>
        <button className="btn" disabled={!data.has_more || !last} onClick={() => last && page([...offsets, last.id])}>下一批</button>
      </div>}
      {receipt && <LedgerReview id="ledger.retry" review={receipt} />}
    </section>
  )
}

export function Queues({ app }: { app: string }) {
  const [offset, page] = useState(0)
  const result = useLedger<Delivery>('ledger.delivery', { app, offset })
  const data = result.data
  if (result.error) return <Notice>{managementError(result.error)}</Notice>
  if (!data) return <Pending />
  return (
    <section className="grid min-w-0 gap-3" aria-label="投递与隔离">
      <small>原中心在线后，待传批次按原配对身份自动重试。切换中心不会改投旧批次。争议暂存暂停自动重放。</small>
      <strong>待传 {data.queue.pending - data.queue.paused} 批 · 暂停 {data.queue.paused} 批 · 暂存 {data.queue.staged} · 隔离 {data.queue.quarantined} 条</strong>
      <small>用量上次成功 {observedAt(data.usage.last_success)} · 剩余 {data.usage.remaining ?? '未知'} · 延后 {data.usage.deferred ?? '未知'}</small>
      {data.usage.rescan_required && <Notice>采集绑定已变化。请先核对新来源和已确认进度。</Notice>}
      {!data.items.length ? <p className="helper">本页没有投递记录。</p> :
        <Table columns={['来源节点', '投递来源', '最近入账', '积压', '重试与冲突']}>
          {data.items.map(row => (
            <tr key={row.node + ':' + row.lane}>
              <td><SourceNode id={row.node} /></td><td title={row.lane}>{laneName(row.lane)}</td>
              <td>{observedAt(row.last_success)}</td>
              <td><Backlog row={row} /></td><td><Replay row={row} /></td>
            </tr>
          ))}
        </Table>}
      <Pages offset={offset} more={data.has_more} onChange={page} />
      <Conflicts app={app} />
    </section>
  )
}
