import { useState } from 'react'
import { Audit, type Entry } from '../../callers/Audit'
import { policyName, reasonName } from '../../proxy/routes'
import { stageTitle, type Stage } from '../../proxy/filterPlan'
import { Empty, Notice, Pending, Table, time } from '../../ui'
import { managementError } from '../review'
import { useCallers, useRead, uuid, type App, type Directory } from './data'

const outcomes = {
  pending: '进行中', unsubmitted: '确认未提交', rejected: '明确拒绝', success: '成功', failed: '失败',
  unknown: '结果未知', cancelled: '已取消', denied: '授权拒绝',
}
interface Attempt {
  request_id: string
  at: number
  attempt: string
  attempt_number: number
  provider_id: string
  provider_revision: number
  policy: string
  reason: string
  outcome: keyof typeof outcomes
  filter_failure: Stage | null
}
interface Page { items: Attempt[]; has_more: boolean }

function History({ app, caller, revision }: { app: App; caller: string; revision: number }) {
  const history = useRead<{ entries: Entry[] }>('providers.audit', { app, caller, revision }, result =>
    Array.isArray(result?.entries) && result.entries.length <= 25 && result.entries.every(item =>
      uuid.test(item?.attempt) && uuid.test(item.provider_id) &&
      [item.at, item.revision, item.provider_revision].every(Number.isSafeInteger) &&
      [item.model, item.policy, item.reason, item.outcome].every(value => typeof value === 'string')))
  return <Audit caller={caller} history={history} />
}

function Admission({ app }: { app: App }) {
  const list = useCallers(app)
  const [id, select] = useState('')
  if (list.error) return <Notice>{managementError(list.error)}</Notice>
  if (!list.data?.callers.length) return null
  const item = list.data.callers.find(row => row.caller === id)
  return <div className="grid min-w-0 gap-3">
    <label className="field">查看调用方准入记录
      <select value={item?.caller ?? ''} onChange={event => select(event.target.value)}>
        <option value="">选择调用方</option>
        {list.data.callers.map(row => <option key={row.caller} value={row.caller}>
          {row.caller} · 修订 {row.revision}{row.enabled ? '' : ' · 已撤销'}
        </option>)}
      </select>
    </label>
    {item && <History app={app} caller={item.caller} revision={item.revision} />}
  </div>
}

export function Attempts({ app, data }: { app: App; data: Directory }) {
  const [offset, page] = useState(0)
  const query = useRead<Page>('providers.history', { app, offset }, value => Array.isArray(value?.items) &&
    value.items.length <= 20 && typeof value.has_more === 'boolean' && value.items.every(row =>
      uuid.test(row?.attempt) && uuid.test(row.request_id) && uuid.test(row.provider_id) &&
      [row.at, row.attempt_number, row.provider_revision].every(Number.isSafeInteger) &&
      Object.hasOwn(outcomes, row.outcome) && (row.filter_failure == null || Object.hasOwn(stageTitle, row.filter_failure))))
  if (query.error) return <Notice>{managementError(query.error)}</Notice>
  if (!query.data) return <Pending />
  return <>
    <Admission app={app} />
    <div className="flex flex-wrap items-center justify-between gap-2">
      <small>目标代理全部尝试 · 读取于 {time(query.dataUpdatedAt / 1000)} · 仅含路由和结果，未保存正文。</small>
      <button className="btn small" disabled={query.isFetching} onClick={() => void query.refetch()}>刷新请求路径</button>
    </div>
    {query.data.items.length ? <Table columns={['实际路径', '请求与时间', '策略', '结果']}>
      {query.data.items.map(row => {
        const provider = data.providers.find(p => p.id === row.provider_id && p.revision === row.provider_revision)
        return (
          <tr key={row.attempt}>
            <td className="wrap">
              <div className="stack">
                <strong>本机代理 → {provider?.name ?? row.provider_id} · 修订 {row.provider_revision}</strong>
                {provider && <small>{provider.model} · {provider.base_url}</small>}
              </div>
            </td>
            <td><span className="stack">{time(row.at)}
              <small>{row.request_id.slice(0, 8)} · 第 {row.attempt_number} 次</small>
            </span></td>
            <td><span className="stack">{policyName(row.policy)}<small>{reasonName(row.reason)}</small></span></td>
            <td className="wrap"><span className="stack">{outcomes[row.outcome]}
              {row.filter_failure && <small>中止于 {stageTitle[row.filter_failure]}</small>}
            </span></td>
          </tr>
        )
      })}
    </Table> : <Empty title="尚无代理请求">启用代理或启动客户端本身不会发送模型请求。</Empty>}
    {query.data.items.some(row => row.outcome === 'unknown') &&
      <Notice>部分请求结果未知，可能已计费。请先向上游核对，不会自动重发。</Notice>}
    <div className="flex flex-wrap justify-end gap-2">
      <button className="btn small" disabled={!offset} onClick={() => page(offset - 20)}>上一页</button>
      <button className="btn small" disabled={!query.data.has_more} onClick={() => page(offset + 20)}>下一页</button>
    </div>
  </>
}
