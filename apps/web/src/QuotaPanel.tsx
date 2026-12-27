import { useId, useState, type FormEvent } from 'react'
import { ChevronLeft, ChevronRight, ListFilter } from 'lucide-react'
import { appName, findAction } from './contracts'
import { useDashboard, useRead, useReadEach } from './dashboard'
import {
  amount,
  binding,
  quotaInput,
  targetName,
  unit,
  type Filters,
  type Metric,
  type Observation,
  type QuotaReport,
  type QuotaTarget,
  type Sample,
} from './quota'
import { QuotaTargets } from './QuotaTargets'
import { QuotaLogin } from './native/QuotaLogin'
import { Badge, DataState, Notice, Panel, Pending, Table, time, translate } from './ui'
import './quota.css'

const pageSize = 12
const statuses = [
  'ok',
  'auth_expired',
  'rate_limited',
  'timeout',
  'unavailable',
  'unsupported',
  'binding_missing',
  'binding_changed',
  'hub_only',
  'unverified',
  'invalid_response',
  'upstream_error',
]

function date(at: number) {
  const d = new Date(at * 1000)
  return d.getFullYear() === new Date().getFullYear()
    ? time(at)
    : d.toLocaleString('zh-CN', { hour12: false })
}

function age(at: number) {
  const seconds = Math.floor(Date.now() / 1000) - at
  if (seconds < 0) return '观测时间晚于本机'
  if (seconds < 60) return '刚刚'
  if (seconds < 3600) return Math.floor(seconds / 60) + ' 分钟前'
  if (seconds < 86400) return Math.floor(seconds / 3600) + ' 小时前'
  return Math.floor(seconds / 86400) + ' 天前'
}

export function QuotaValue({ metric }: { metric: Metric }) {
  const label = unit(metric.unit)
  return (
    <div className="quota-value">
      <span>{metric.label}</span>
      {metric.percent != null && (
        <>
          <progress max="100" value={metric.percent} aria-label={metric.label} />
          <b>已用 {amount(metric.percent)}%</b>
        </>
      )}
      {metric.used != null && (
        <span>
          已用 {amount(metric.used)}
          {metric.total != null && ' / ' + amount(metric.total)} {label}
        </span>
      )}
      {metric.total != null && metric.used == null && (
        <span>
          总量 {amount(metric.total)} {label}
        </span>
      )}
      {metric.remaining != null && (
        <span>
          剩余 {amount(metric.remaining)} {label}
        </span>
      )}
      {metric.reset_at != null && (
        <small>
          {date(metric.reset_at)} {metric.reset_at * 1000 <= Date.now() ? '已到重置时间' : '重置'}
        </small>
      )}
    </div>
  )
}

type Props = {
  app: string
  source: string
  accountNode: string
  history: Observation[]
  filter: Filters
  apply: (values: Filters) => void
}

function FilterForm({
  app,
  accountNode,
  history,
  filter,
  apply,
  targets,
  samples,
}: Props & {
  targets: QuotaTarget[]
  samples: Sample[]
}) {
  const prefix = useId()
  const accounts = new Map<string, string>()
  const providers = new Map<string, string>()
  const ids = new Map<string, string>()
  for (const row of [...history, ...samples]) {
    const ref = row.target_v2
    if (ref?.account_ref && row.node === accountNode && row.app === app) accounts.set(ref.account_ref, '')
    if (ref?.id) ids.set(ref.id, '')
    if (row.provider) providers.set(row.provider, '')
  }
  for (const target of targets) {
    if (target.account_ref) accounts.set(target.account_ref, target.account_name ?? '')
    if (target.provider_ref) providers.set(target.provider_ref, target.provider_name ?? '')
    ids.set(target.id, targetName(target))
  }
  const accountDisabled = !app || !accountNode
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    const values: Filters = {}
    for (const key of ['account_ref', 'provider', 'target_id', 'status'] as const) {
      const value = String(form.get(key) ?? '').trim()
      if (value) values[key] = value
    }
    apply(values)
  }
  function field(
    key: 'account_ref' | 'provider' | 'target_id',
    label: string,
    options: Map<string, string>,
    disabled = false,
  ) {
    return (
      <label className="field">
        <span>{label}</span>
        <input
          name={key}
          aria-label={label}
          defaultValue={filter[key]}
          maxLength={256}
          list={prefix + key}
          autoComplete="off"
          placeholder={disabled ? '先选节点和应用' : '输入或选择 ID'}
          disabled={disabled}
        />
        <datalist id={prefix + key}>
          {Array.from(options, ([value, name]) => (
            <option key={value} value={value}>
              {name}
            </option>
          ))}
        </datalist>
      </label>
    )
  }
  return (
    <form className="quota-filters" onSubmit={submit}>
      {field('account_ref', '配额账号', accounts, accountDisabled)}
      {field('provider', '配额供应商', providers)}
      {field('target_id', '目标 ID', ids)}
      <label className="field">
        <span>观测结果</span>
        <select name="status" aria-label="观测结果" defaultValue={filter.status}>
          <option value="">全部结果</option>
          {statuses.map((s) => (
            <option key={s} value={s}>
              {translate(s)}
            </option>
          ))}
        </select>
      </label>
      <div className="flex gap-2">
        <button type="submit" className="btn small">
          <ListFilter />
          筛选配额
        </button>
        {Object.keys(filter).length > 0 && (
          <button type="button" className="link" onClick={() => apply({})}>
            清空
          </button>
        )}
      </div>
    </form>
  )
}

function Recent({ report, targets }: { report: QuotaReport; targets: QuotaTarget[] }) {
  const { nodes } = useDashboard()
  const directory = new Map(targets.map((entry) => [binding(entry.node, entry.app, entry), entry]))
  return (
    <>
      <div className="quota-summary">
        <strong>
          {report.total} 个目标 · {report.pools} 个额度池
        </strong>
        <small>{report.measured_pools} 个池有成功样本。按同一额度池的最近成功值汇总，含历史值。</small>
        {report.balances?.map((row, index) => (
          <span key={index}>
            {row.key} · {row.pools} 池合计剩余 {amount(row.remaining)} {unit(row.unit)}
            {row.reset_at != null && ' · ' + date(row.reset_at) + ' 重置'}
          </span>
        ))}
      </div>
      <Table columns={['来源 / 目标', '账号 / 套餐', '最近观测', '上次成功的额度']}>
        {report.items.map((row) => {
          const ref = row.target_v2
          const key = binding(row.node, row.app, ref)
          const entry = directory.get(key)
          const unverifiedLogin =
            ref.id === 'native:current' && (!ref.pool_ref || ref.pool_ref !== entry?.pool_ref)
          const target = unverifiedLogin ? undefined : entry
          const host = nodes.find((n) => n.id === row.node)
          const success = row.last_success_at
          return (
            <tr key={key}>
              <td className="wrap">
                <span className="stack">
                  <strong>
                    {appName(row.app)} · {host?.name ?? row.node}
                  </strong>
                  <small>{target ? targetName(target) : ref.id}</small>
                  {target && <small>{ref.id}</small>}
                  <small title={ref.revision}>修订 {ref.revision.slice(0, 12)}</small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {unverifiedLogin ? (
                    <small>采样时的登录，无法核实为同一账号</small>
                  ) : (
                    target?.account_name || ref.account_ref || '—'
                  )}
                  <small>套餐 · {ref.plan ?? '未知'}</small>
                  <small>供应商 · {target?.provider_name || row.provider}</small>
                </span>
              </td>
              <td>
                <span className="stack">
                  <Badge status={row.status} />
                  <small>{date(row.at)}</small>
                  {target && <QuotaLogin app={row.app} target={target} observation={row} />}
                </span>
              </td>
              <td className="wrap">
                {success == null ? (
                  '暂无成功样本'
                ) : (
                  <div className="stack">
                    <small>
                      {(row.status !== 'ok' || unverifiedLogin) && '历史值 · '}
                      {age(success)} · {date(success)}
                    </small>
                    {row.metrics.map((metric, i) => (
                      <QuotaValue metric={metric} key={i} />
                    ))}
                  </div>
                )}
              </td>
            </tr>
          )
        })}
      </Table>
    </>
  )
}

export function QuotaPanel(props: Props) {
  const { source, app, filter, accountNode } = props
  const {
    actions,
    snapshot: { node },
  } = useDashboard()
  const [offset, setOffset] = useState(0)
  const current = !source || source === node.id
  const queries = useReadEach<{ targets: QuotaTarget[] }>('quota.targets', 'default', current ? app : null)
  const report = useRead<QuotaReport>('telemetry.quota_status', {
    ...(source && { node: source }),
    ...(app && { app }),
    ...quotaInput(actions, 'telemetry.quota_status', filter, accountNode),
    offset,
    limit: pageSize,
  })
  if (!queries.length && !report.supported) return null
  const groups = queries.map(({ action, data, error, isPending }) => {
    const entries = data?.targets ?? []
    const ids = new Set(entries.map((t) => t.id))
    const valid =
      action.app &&
      ids.size === entries.length &&
      entries.every(
        (target) => target.node === node.id && target.app === action.app && target.id && target.revision,
      )
    return { action, error, isPending, valid, entries: valid && !error ? entries : [] }
  })
  const targets = groups.flatMap((group) => group.entries)
  const historyFields = findAction(actions, 'telemetry.quota')?.capability.input_schema.properties
  const limited = Object.keys(filter).some((name) => !historyFields?.[name])
  const shown = (entry: QuotaTarget) =>
    (!filter.provider || (entry.provider_ref ?? entry.kind) === filter.provider) &&
    (!filter.target_id || entry.id === filter.target_id) &&
    (!filter.account_ref || entry.account_ref === filter.account_ref)
  return (
    <Panel title="账号与额度" extra={<small>最近状态不受上方时间范围限制</small>} className="quota-panel">
      {report.supported && (
        <>
          <FilterForm {...props} targets={targets} samples={report.data?.items ?? []} />
          {limited && <Notice>此节点的历史插件不支持全部目标筛选条件，配额观测仍按支持的字段展示。</Notice>}
          <DataState query={report} empty={!report.data?.items.length ? '暂无指定目标的额度记录' : ''}>
            {report.data && <Recent report={report.data} targets={targets} />}
          </DataState>
          {(report.data?.has_more || offset > 0) && (
            <div className="pages">
              <button
                className="icon-btn"
                aria-label="上一页额度"
                disabled={!offset}
                onClick={() => setOffset(Math.max(0, offset - pageSize))}
              >
                <ChevronLeft size={16} />
              </button>
              第 {Math.floor(offset / pageSize) + 1} 页
              <button
                className="icon-btn"
                aria-label="下一页额度"
                disabled={!report.data?.has_more}
                onClick={() => setOffset(offset + pageSize)}
              >
                <ChevronRight size={16} />
              </button>
            </div>
          )}
        </>
      )}
      {groups.length > 0 && (
        <>
          <p className="panel-note">
            下方列出 {node.name}{' '}
            的查询目标。仅查询不写入历史。勾选同一应用的目标后可批量入账。联网前需确认，刷新页面只读取目录与账本。
          </p>
          {groups.map(({ action, isPending, error, valid, entries }) => {
            const visible = entries.filter(shown)
            if (isPending) return <Pending key={action.app} />
            if (error || !valid)
              return (
                <Notice key={action.app}>
                  {appName(action.app)} · {error?.message || '目标或节点身份不符，请重新读取目录。'}
                </Notice>
              )
            return visible.length > 0 && <QuotaTargets key={action.app} app={action.app} targets={visible} />
          })}
          {!targets.some(shown) && groups.every((g) => g.valid && !g.error && !g.isPending) && (
            <p className="panel-note">当前节点没有匹配的目标。</p>
          )}
        </>
      )}
    </Panel>
  )
}
