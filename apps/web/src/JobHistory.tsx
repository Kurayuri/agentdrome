import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { appName, record } from './contracts'
import { useDashboard } from './dashboard'
import { DataState, Empty, Table, number, time } from './ui'
import { Pages, pageSize } from './UsagePages'

const statuses = {
  running: '执行中',
  ok: '成功',
  partial: '部分完成',
  failed: '失败',
  unknown: '结果未知',
  cancelled: '调用前已取消',
}
const triggers = { start: '服务启动', settings: '策略变更', timer: '定时', source: '来源变更' }
const reasons = {
  host_interrupted: '主机中断',
  partial: '存在冲突',
  usage_failed: '用量采集异常',
  quota_unavailable: '配额不可用',
  unavailable: '插件不可用',
  collection_failed: '采集失败',
  interrupted: '操作中断',
}
interface Attempt {
  app: string
  lane: 'usage' | 'quota'
  started_at: number
  finished_at?: number
  operation: string
  status: keyof typeof statuses
  trigger: keyof typeof triggers
  error?: keyof typeof reasons
  failures: number
  last_success?: number
  retry_at?: number
  next_eligible_at?: number
}
export interface Jobs {
  latest: Attempt[]
  history: Attempt[]
  limit: number
}
function Attempts() {
  const { api, local } = useDashboard()
  const query = useQuery({
    queryKey: ['local', local.id, 'jobs'],
    queryFn: async ({ signal }) => {
      const reply = await api.local({ action: 'jobs' }, signal)
      if (
        reply.status !== 'ok' ||
        !record(reply.result) ||
        !Array.isArray(reply.result.latest) ||
        !Array.isArray(reply.result.history)
      ) {
        throw new Error('本机尚未提供任务历史。')
      }
      return reply.result as unknown as Jobs
    },
    refetchInterval: 10000,
  })
  return (
    <DataState query={{ ...query, supported: true }}>
      {query.data && <JobTable jobs={query.data} />}
    </DataState>
  )
}

// Management may read a different node. Keep the table independent of the
// local-only API so a remote view never falls back to this browser's host.
export function JobTable({ jobs }: { jobs: Jobs }) {
  const [archived, setArchived] = useState(false)
  const [offset, setOffset] = useState(0)
  const rows = archived ? jobs.history : jobs.latest
  const visible = rows.slice(offset, offset + pageSize)
  return (
    <>
      <div className="local-row">
        <small>
          用量与配额分别计时，最多 {number(jobs.limit)}{' '}
          路并发。下次可执行时间以来源可用且定时采集开启为前提。
        </small>
        <button
          className="btn small"
          onClick={() => {
            setOffset(0)
            setArchived(!archived)
          }}
        >
          {archived ? '查看最近状态' : '查看执行历史'}
        </button>
      </div>
      {visible.length ? (
        <Table
          columns={['应用与任务', '触发与开始时间', '结果', '最近成功', archived ? '结束时间' : '下次可执行']}
        >
          {visible.map((row) => (
            <tr key={row.operation}>
              <td>
                {appName(row.app)} · {row.lane === 'usage' ? '用量' : '配额'}
              </td>
              <td>
                {triggers[row.trigger]} · {time(row.started_at)}
              </td>
              <td>
                <span className="stack">
                  {statuses[row.status]}
                  {row.error && (
                    <small>
                      {reasons[row.error]} · 连续 {number(row.failures)} 次未完成
                    </small>
                  )}
                  {!!row.retry_at && <small>退避至 {time(row.retry_at)}</small>}
                </span>
              </td>
              <td>{time(row.last_success)}</td>
              <td>{time(archived ? row.finished_at : row.next_eligible_at)}</td>
            </tr>
          ))}
        </Table>
      ) : <Empty title="暂无任务记录" />}
      <Pages offset={offset} more={offset + pageSize < rows.length} onChange={setOffset} />
    </>
  )
}
export function JobHistory() {
  const { local, snapshot } = useDashboard()
  const [show, setShow] = useState(false)
  if (local.id !== snapshot.node.id) return null
  return (
    <section className="panel delivery" aria-label="定时采集记录">
      <button className="delivery-open" aria-expanded={show} onClick={() => setShow(!show)}>
        定时采集记录 <small>{show ? '收起' : '查看任务与退避'}</small>
      </button>
      {show && <Attempts />}
    </section>
  )
}
