import { useEffect, useRef, useState, type FormEvent } from 'react'
import { useQuery } from '@tanstack/react-query'
import { RefreshCw, Search } from 'lucide-react'
import { ApiError } from '../api'
import { appName } from '../contracts'
import { Empty, Notice, Panel, Pending, Table, time } from '../ui'
import { Pages, pageSize } from '../UsagePages'
import { CollectionReadback } from './Collection'
import { useControl, type Operation } from './control'

const states = {
  preview: ['等待确认', 'wait'],
  running: ['执行中', 'wait'],
  succeeded: ['已完成', 'good'],
  failed: ['执行失败', 'bad'],
  unknown: ['结果未知', 'wait'],
  cancelled: ['已取消', 'mute'],
  expired: ['预演过期', 'mute'],
}
const reasons: Record<string, string> = {
  host_interrupted: '服务中断，执行结果尚未核实。',
  conflict: '目标状态或授权已变化，请核对后重新预演。',
  expired: '预演已失效，请重新预演。',
  forbidden: '目标节点拒绝了此次操作，请核对授权。',
  verification_failed: '回读校验未通过。',
  plugin_timeout: '插件响应超时。',
  offline: '目标节点离线。',
  storage_error: '目标节点无法保存或读取状态。',
  invalid_request: '请核对输入内容。',
  unsupported: '目标节点不支持此操作。',
}
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i

type Rows = { observed_at: number; operations: Operation[] }
type Single = { observed_at: number; operation: Operation }

function valid(row: Operation, node: string) {
  return row?.node === node && uuid.test(row.id) && Object.hasOwn(states, row.state) &&
    typeof row.action === 'string' && typeof row.scope?.app === 'string' &&
    typeof row.scope.instance === 'string' &&
    [row.updated_at, row.created_at, row.expires_at].every(Number.isSafeInteger)
}

function useHistory(id: string) {
  const { local, node, epoch, request } = useControl()
  return useQuery({
    queryKey: ['management', local.id, node.id, 'operations', epoch, id],
    gcTime: 0,
    staleTime: 0,
    networkMode: 'always',
    queryFn: async ({ signal }): Promise<Rows> => {
      let data: Rows
      if (id) {
        const reply = await request<Single>({ type: 'get', id }, signal)
        if (reply.operation?.id !== id) throw new Error('操作 ID 不匹配，请核对目标节点。')
        data = { observed_at: reply.observed_at, operations: [reply.operation] }
      } else {
        data = await request<Rows>({ type: 'list' }, signal)
      }
      if (!Array.isArray(data.operations) || !Number.isSafeInteger(data.observed_at) ||
          !data.operations.every(row => valid(row, node.id))) {
        throw new Error('目标节点返回的操作记录不完整。')
      }
      return data
    },
    refetchInterval: ({ state }) => {
      if (state.error) return false
      const rows = state.data?.operations
      if (rows?.some(row => row.state === 'running')) return 2_000
      if (rows?.some(row => row.state === 'preview')) return 5_000
      return false
    },
  })
}

function Progress({ row }: { row: Operation }) {
  const [label, tone] = states[row.state]
  return (
    <span className="stack">
      <span className={'badge ' + tone}><i />{label}</span>
      {row.state === 'preview' && <small>有效至 {time(row.expires_at)}</small>}
      {row.error && <small>{Object.hasOwn(reasons, row.error) ? reasons[row.error] : '请核对目标状态。'}</small>}
    </span>
  )
}

function Detail({ row }: { row: Operation }) {
  const { node, allowed } = useControl()
  const [show, setShow] = useState(false)
  return (
    <div className="grid min-w-0 gap-3 p-4" aria-label="操作详情">
      <div className="stack">
        <strong>{node.name} · 创建于 {time(row.created_at)}</strong>
        <small className="mono">节点 ID · {row.node}</small>
        <small className="mono">操作 ID · {row.id}</small>
      </div>
      {row.state === 'unknown' && <Notice>无法确定变更是否已生效。请先核对目标的实际状态，系统不会自动重发。</Notice>}
      {row.state === 'running' && <small>目标正在执行，页面将自动更新进度。已开始的操作无法撤回。</small>}
      {row.state === 'preview' && <small>此操作尚未执行。只能从原预演窗口确认，或在此取消。</small>}
      {row.action.startsWith('collection.') && allowed('collection.status') && (
        <>
          <button className="btn small justify-self-start" aria-expanded={show} onClick={() => setShow(!show)}>
            {show ? '收起采集计划' : '核对当前采集计划'}
          </button>
          {show && <CollectionReadback key={row.state} />}
        </>
      )}
    </div>
  )
}

function Records({ initialId }: { initialId: string }) {
  const { node, actions, request, allowed } = useControl()
  const [input, setInput] = useState(initialId)
  const [id, setId] = useState(initialId)
  const [offset, setOffset] = useState(0)
  const history = useHistory(id)
  const [cancelling, setCancelling] = useState('')
  const [failure, setFailure] = useState('')
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [])
  const offline = history.error instanceof ApiError && ['offline', 'network'].includes(history.error.code)
  const data = !history.error || offline ? history.data : undefined
  const rows = data?.operations ?? []
  const current = Math.min(offset, Math.floor(Math.max(0, rows.length - 1) / pageSize) * pageSize)

  function select(value: string) {
    setInput(value)
    setId(value)
    setFailure('')
    setOffset(0)
    if (value === id) void history.refetch()
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const value = input.trim().toLowerCase()
    if (value && !uuid.test(value)) {
      setFailure('请输入完整的操作 ID。')
      return
    }
    select(value)
  }

  async function cancel(operation: Operation) {
    if (pending.current || history.error || operation.state !== 'preview') return
    const controller = new AbortController()
    pending.current = controller
    setCancelling(operation.id)
    setFailure('')
    try {
      const reply = await request<Single>({ type: 'cancel', id: operation.id }, controller.signal)
      if (!valid(reply.operation, node.id) || reply.operation.id !== operation.id ||
          reply.operation.state !== 'cancelled') throw new Error('取消尚未核实。')
    } catch {
      if (!controller.signal.aborted) setFailure('未能确认取消结果，请查看最新状态。系统不会重发取消请求。')
    } finally {
      if (!controller.signal.aborted) {
        // Re-read even on a lost response. Never submit the operation again.
        await history.refetch()
        pending.current = null
        setCancelling('')
      }
    }
  }

  return (
    <Panel title={node.name + ' · 操作记录'} label="目标操作记录"
      extra={
        <button className="btn small" disabled={history.isFetching || !!cancelling}
          onClick={() => { setFailure(''); void history.refetch() }}>
          <RefreshCw className={history.isFetching ? 'spin' : ''} />刷新记录
        </button>
      }>
      <form className="flex min-w-0 flex-wrap items-end gap-2 px-5 pb-4" onSubmit={submit}>
        <label className="field min-w-0 flex-1">
          <span>操作 ID</span>
          <input className="mono" value={input} maxLength={64} autoComplete="off" spellCheck={false}
            placeholder="输入完整 ID" onChange={event => setInput(event.target.value)} />
        </label>
        <div className="flex flex-wrap gap-2">
          <button className="btn" disabled={!!cancelling || !input.trim()}><Search size={15} />查询操作</button>
          {id && <button type="button" className="btn" disabled={!!cancelling} onClick={() => select('')}>查看最近操作</button>}
        </div>
      </form>
      {failure && <Notice>{failure}</Notice>}
      {history.error && (
        <Notice>
          {history.error instanceof ApiError && history.error.code === 'not_found'
            ? '此节点没有可查看的对应操作。请核对操作 ID 和目标节点。' : history.error.message}
          {data && ' 仅显示上次读取的记录。'}
        </Notice>
      )}
      {history.isPending && <Pending />}
      {data && !rows.length && <Empty title="暂无操作记录" />}
      {data && !!rows.length && (
        <>
          <Table columns={['操作与范围', '状态', '更新时间', '操作']}>
            {rows.slice(current, current + pageSize).map(row => {
              const action = actions.find(item => item.id === row.action)
              const scope = [appName(row.scope.app), action?.app_scoped ? '全部实例' : row.scope.instance].filter(Boolean).join(' · ')
              return (
                <tr key={row.id}>
                  <td className="wrap">
                    <span className="stack">
                      <strong>{action?.title ?? row.action}</strong>
                      {scope && <small>{scope}</small>}
                      {!id && <small className="mono">{row.id}</small>}
                    </span>
                  </td>
                  <td className="wrap"><Progress row={row} /></td>
                  <td>{time(row.updated_at)}</td>
                  <td>
                    <div className="flex flex-wrap gap-2">
                      {!id && (
                        <button className="link" disabled={!!cancelling} onClick={() => select(row.id)}>查看详情</button>
                      )}
                      {row.state === 'preview' && action?.cancel === 'preview' && allowed(row.action) && (
                        <button className="link danger" disabled={!!cancelling || !!history.error}
                          onClick={() => void cancel(row)}>
                          {cancelling === row.id ? '取消中…' : '取消预演'}
                        </button>
                      )}
                      {id && row.state !== 'preview' && <small>不可取消</small>}
                    </div>
                  </td>
                </tr>
              )
            })}
          </Table>
          {id && <Detail key={id} row={rows[0]} />}
          <Pages offset={current} more={current + pageSize < rows.length} onChange={setOffset} />
        </>
      )}
      {data && (
        <p className="panel-note">
          {id ? '按操作 ID 查询' : '最近 100 项内的授权操作'} · 目标观测于 {time(data.observed_at)} · 仅待确认的预演可取消
        </p>
      )}
    </Panel>
  )
}

export function History({ initialId = '' }: { initialId?: string }) {
  const { node } = useControl()
  return <Records key={node.id + ':' + initialId} initialId={initialId} />
}
