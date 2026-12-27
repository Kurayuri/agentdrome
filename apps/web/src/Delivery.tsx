import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { RefreshCw } from 'lucide-react'
import { appName, findAction, type Action } from './contracts'
import { useDashboard } from './dashboard'
import { DataState, Table, number, translate } from './ui'
import { Pages, pageSize } from './UsagePages'
import { DeliverySources, observedAt, SourceNode } from './DeliverySources'
import { maintenanceAction } from './ledger/maintenance'
import './delivery.css'

export interface Lane {
  node: string
  lane: string
  pending: number
  first_pending_at?: number | null
  last_success?: number | null
  last_error?: string | null
  checked?: number | null
  paused: number
  unbound: number
  staged: boolean
  staged_records: number | null
  first_staged_at?: number | null
  staged_replay: boolean
  delivery_error?: string
  delivery_checked?: number
  quarantined: number
  first_conflict_at?: number | null
  retry_at?: number | null
  disputed?: number
  incompatible?: number
}
interface Report {
  diagnostics?: { items: Lane[]; has_more: boolean }
}

export function laneName(lane: string) {
  switch (lane) {
    case 'usage':
      return '会话用量'
    case 'quota':
      return '当前配额'
    case 'gateway':
      return '网关实测'
    default:
      return '指定配额 · ' + lane.slice(6, 18)
  }
}

export function Backlog({ row }: { row: Lane }) {
  return (
    <span className="stack">
      {row.lane === 'gateway' ? (
        <strong>{number(row.pending)} 条待入账</strong>
      ) : (
        <>
          <strong>{number(row.pending - row.paused)} 批待传</strong>
          {row.paused > 0 && <small>暂停 {number(row.paused)} 批（原中心未连接或已更换）</small>}
          {row.unbound > 0 && <small>其中 {number(row.unbound)} 批缺少原配对依据</small>}
          {row.staged && (
            <small>
              本机暂存 {number(row.staged_records ?? undefined)} 条 · {observedAt(row.first_staged_at)}
            </small>
          )}
        </>
      )}
      {row.pending > 0 && <small>最早观测 {observedAt(row.first_pending_at)}</small>}
    </span>
  )
}

export function Replay({ row }: { row: Lane }) {
  if (row.lane === 'gateway')
    return (
      <span className="stack">
        按来源节点重试
        {!!row.disputed && <small>争议批次涉及 {number(row.disputed)} 条，待逐条核对</small>}
        {!!row.incompatible && <small>账本未确认新版字段 {number(row.incompatible)} 条</small>}
      </span>
    )
  return (
    <span className="stack">
      {row.staged
        ? row.staged_replay
          ? '可重试暂存入账'
          : '争议批次暂停自动重试'
        : row.pending > row.paused
          ? '按原配对补传'
          : row.paused
            ? '等待原配对恢复'
            : '无需补传'}
      {row.quarantined > 0 && (
        <small>
          已隔离 {number(row.quarantined)} 条 · 最早 {observedAt(row.first_conflict_at)}
        </small>
      )}
      {row.retry_at != null && <small>配额查询退避至 {observedAt(row.retry_at)}</small>}
      {row.last_error && (
        <small>
          {translate(row.last_error)} · {observedAt(row.checked)}
        </small>
      )}
      {row.delivery_error && (
        <small>
          {translate(row.delivery_error)} · {observedAt(row.delivery_checked)}
        </small>
      )}
    </span>
  )
}

function Queue({ action }: { action: Action }) {
  const { local, api } = useDashboard()
  const [offset, setOffset] = useState(0)
  const input = { diagnostics: true, limit: pageSize, offset }
  const query = useQuery({
    queryKey: ['read', local.id, action.plugin, action.capability.id, action.app, action.instance, input],
    queryFn: ({ signal }) => api.read<Report>(local.id, action, input, signal),
    enabled: local.online,
  })
  const rows = query.data?.diagnostics
  return (
    <>
      <small>按应用查看本机全部积压。投递状态不受账本时间筛选影响。入账时间指本机确认时间。</small>
      <button
        className="btn small delivery-refresh"
        disabled={query.isFetching || !local.online}
        onClick={() => void query.refetch()}
      >
        <RefreshCw />
        刷新投递状态
      </button>
      <DataState
        query={{ ...query, supported: true }}
        empty={!rows ? '插件未提供投递诊断' : !rows.items.length ? '当前应用尚无投递记录' : undefined}
      >
        <Table columns={['来源节点', '投递来源', '最近入账', '积压', '回放与冲突']}>
          {rows?.items.map((row) => (
            <tr key={JSON.stringify([row.node, row.lane])}>
              <td className="wrap">
                <SourceNode id={row.node} />
              </td>
              <td className="wrap" title={row.lane}>
                {laneName(row.lane)}
              </td>
              <td className="wrap">{observedAt(row.last_success)}</td>
              <td className="wrap">
                <Backlog row={row} />
              </td>
              <td className="wrap">
                <Replay row={row} />
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      <Pages offset={offset} more={rows?.has_more} onChange={setOffset} />
      {rows?.items.some((item) => item.quarantined > 0) && (
        <small>
          先在本机核对隔离项 <code>agentdrome invoke telemetry.conflicts --app {action.app}</code>
          。查看状态不会重试。
        </small>
      )}
    </>
  )
}

export function Delivery() {
  const { local, snapshot, actions, launch, openManagement } = useDashboard()
  const [open, setOpen] = useState(false)
  const [selected, setSelected] = useState('')
  if (local.id !== snapshot.node.id || !local.online) return null
  const available = actions.filter(
    (a) =>
      a.app &&
      a.instance === 'default' &&
      a.capability.id === 'telemetry.health' &&
      a.capability.effect === 'read' &&
      a.capability.input_schema.properties?.diagnostics?.type === 'boolean',
  )
  const sources = findAction(actions, 'telemetry.sources')?.capability.effect === 'read'
  const maintain = maintenanceAction(actions)
  if (!available.length && !sources && !maintain) return null
  const current = available.find((a) => a.app === selected) ?? available[0]
  return (
    <section className="panel delivery" aria-label="本机数据维护">
      <button className="delivery-open" aria-expanded={open} onClick={() => setOpen(!open)}>
        本机数据维护 <small>{open ? '收起' : '查看投递与来源'}</small>
      </button>
      {open && (
        <>
          {current && (
            <section aria-label="投递诊断" className="delivery-section">
              <label className="field">
                投递应用
                <select value={current.app} onChange={(e) => setSelected(e.target.value)}>
                  {available.map((a) => (
                    <option key={a.app} value={a.app}>
                      {appName(a.app)}
                    </option>
                  ))}
                </select>
              </label>
              <Queue action={current} key={JSON.stringify([current.app, current.plugin])} />
            </section>
          )}
          {sources && <DeliverySources />}
          {maintain && (
            <section className="delivery-section" aria-label="账本保留与清理">
              <strong>账本保留与清理</strong>
              <small>
                按来源节点、应用、渠道和 UTC 日期预览影响。所有配额样本都会保留。
                操作不可撤销，请先在「账本备份与恢复」中创建备份。
              </small>
              <button className="btn small delivery-refresh"
                onClick={() => openManagement ? openManagement('ledger') : launch({ action: maintain })}>
                压缩或清理账本
              </button>
            </section>
          )}
        </>
      )}
    </section>
  )
}
