import type { UseQueryResult } from '@tanstack/react-query'
import { DataState, Table, time } from '../ui'

const plans: Record<string, string> = {
  fixed: '固定',
  ordered: '顺序',
  weighted: '加权',
  other: '其他',
}
const decisions: Record<string, string> = {
  reserved: '已预扣一次',
  provider: '供应商或版本不符',
  model: '未授权模型',
  stale: '版本过期',
  revoked: '已撤销授权',
  missing: '无此调用方',
  clock: '时钟回退',
  concurrency: '并发已满',
  budget: '今日次数已用完',
}
const outcomes: Record<string, string> = {
  denied: '未放行',
  pending: '进行中',
  unknown: '结果未知',
  success: '成功',
  rejected: '上游拒绝',
  failed: '失败',
  cancelled: '已取消',
}
export type Entry = {
  attempt: string
  at: number
  revision: number
  provider_id: string
  provider_revision: number
  model: string
  policy: string
  reason: string
  outcome: string
}
const label = (values: Record<string, string>, key: string) =>
  Object.hasOwn(values, key) ? values[key] : '未知'

export function Audit({ caller, history }: {
  caller: string
  history: UseQueryResult<{ entries: Entry[] }>
}) {
  return (
    <section aria-label="路由记录">
      <div className="panel-head">
        <strong className="wrap-anywhere">{caller} · 最近 25 次路由尝试</strong>
        <button className="btn small" disabled={history.isFetching} onClick={() => void history.refetch()}>
          刷新记录
        </button>
      </div>
      <DataState query={{ ...history, supported: true }} empty={history.data?.entries.length === 0 ? '暂无路由记录' : undefined}>
        <Table columns={['本机时间', '供应商与模型', '策略与决策', '结果']}>
          {history.data?.entries.map((row) => (
            <tr key={row.attempt}>
              <td className="wrap">
                <span className="stack">
                  {time(row.at)}
                  <small>授权 v{row.revision}</small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {row.model}
                  <small>
                    {row.provider_id} · v{row.provider_revision}
                  </small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {label(plans, row.policy)}
                  <small>{label(decisions, row.reason)}</small>
                </span>
              </td>
              <td className="wrap">{label(outcomes, row.outcome)}</td>
            </tr>
          ))}
        </Table>
      </DataState>
    </section>
  )
}
