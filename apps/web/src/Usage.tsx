import { useState } from 'react'
import { ChevronLeft, ChevronRight, RefreshCw } from 'lucide-react'
import { appName, findAction } from './contracts'
import { useDashboard, useRead, useReadEach } from './dashboard'
import { GatewayStatus, Sync, type Health } from './UsageSync'
import { Badge, DataState, Empty, Modal, Notice, Panel, Table, number, time, translate } from './ui'

interface Counts {
  requests: number
  input: number
  output: number
  cache_read: number
  cache_write: number
  cost_usd?: Intl.StringNumericLiteral
}
interface Totals extends Counts {
  recorded_usd: Intl.StringNumericLiteral
  estimated_usd: Intl.StringNumericLiteral
  unknown_requests: number
}
interface Summary extends Totals {
  groups: (Totals & { app: string; node: string; model: string })[]
}
interface Detail extends Counts {
  id: string
  app: string
  at: number
  node: string
  source: string
  model: string
  request_model?: string
  pricing_model?: string
  provider: string
  cost_kind: string
  tier?: string
  tier_source?: string
  effort?: string
  end?: number
  success_count?: number
  avg_latency_ms?: string
  latency_ms?: number
  first_token_ms?: number
  status_code?: number
}
type Metric = {
  label: string
  percent?: number
  total?: number
  used?: number
  remaining?: number
  unit?: string
  reset_at?: number
}
interface Observation {
  id: string
  app: string
  node: string
  provider: string
  status: string
  at: number
  metrics: Metric[]
}

const usd = new Intl.NumberFormat('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 6 })

function money(value?: Intl.StringNumericLiteral) {
  if (!value) return '—'
  const n = Number(value)
  if (!Number.isFinite(n)) return '—'
  if (n > 0 && n < 0.000001) return '< $0.000001'
  // Format the original decimal so binary floating point cannot round it twice.
  return '$' + usd.format(value)
}

function ledgerTime(at: number) {
  const date = new Date(at * 1000)
  return at && date.getFullYear() === new Date().getFullYear()
    ? time(at)
    : date.toLocaleString('zh-CN', { hour12: false })
}

function Measurement({ row, close }: { row: Detail; close: () => void }) {
  const fields = [
    ['记录 ID', row.id],
    ['节点 ID', row.node],
    ['数据来源', translate(row.source)],
    ['供应商 ID', row.provider],
    ['模型', row.model],
    ['请求模型', row.request_model],
    ['计价模型', row.pricing_model ?? (row.cost_kind === 'estimate' ? row.model : undefined)],
    ['服务档位', row.tier ?? '未知'],
    ['档位来源', row.tier_source && translate(row.tier_source)],
    ['未缓存输入 / 输出', number(row.input) + ' / ' + number(row.output)],
    ['缓存读取 / 写入', number(row.cache_read) + ' / ' + number(row.cache_write)],
    ['费用（美元）', row.cost_usd ?? '未知'],
    ['计价方式', translate(row.cost_kind)],
    ['汇总截止时间（不含）', row.end != null ? ledgerTime(row.end) : undefined],
  ]
  return (
    <Modal title="计量明细" detail={appName(row.app) + ' · ' + ledgerTime(row.at)} onClose={close}>
      <div className="modal-body">
        <dl className="result">
          {fields.map(([label, value]) =>
            value == null ? null : (
              <div key={label}>
                <dt>{label}</dt>
                <dd>{value}</dd>
              </div>
            ),
          )}
        </dl>
      </div>
    </Modal>
  )
}

function PeriodSummary({ data }: { data: Summary }) {
  const models = new Map<string, number>()
  for (const item of data.groups) models.set(item.model, (models.get(item.model) ?? 0) + item.requests)
  const rows = [...models.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6)
  return (
    <>
      <div className="counts">
        <div>
          请求数<strong>{number(data.requests)}</strong>
        </div>
        <div>
          输入 / 输出 Token
          <strong>
            {number(data.input)} / {number(data.output)}
          </strong>
        </div>
        <div>
          缓存读取 / 写入
          <strong>
            {number(data.cache_read)} / {number(data.cache_write)}
          </strong>
        </div>
        <div>
          已知费用
          <strong title={data.unknown_requests === data.requests ? undefined : data.cost_usd}>
            {data.unknown_requests === data.requests ? '—' : money(data.cost_usd)}
          </strong>
        </div>
      </div>
      <div className="bars">
        {rows.map(([model, count]) => (
          <div key={model}>
            <span>{model || '未知模型'}</span>
            <progress value={count} max={data.requests} aria-label={model + ' 请求占比'} />
            <b>{number(count)}</b>
          </div>
        ))}
      </div>
      <p className="panel-note">
        按请求数显示前六个模型。
        {data.unknown_requests === data.requests ? (
          '当前记录均无可用费用数据。'
        ) : (
          <>
            已记录 <span title={data.recorded_usd}>{money(data.recorded_usd)}</span>，估算{' '}
            <span title={data.estimated_usd}>{money(data.estimated_usd)}</span>。
            {data.unknown_requests > 0 && <>另有 {number(data.unknown_requests)} 次请求费用未知。</>}
          </>
        )}
      </p>
    </>
  )
}

function Pages({
  offset,
  more,
  onChange,
}: {
  offset: number
  more?: boolean
  onChange: (next: number) => void
}) {
  return more || offset > 0 ? (
    <div className="pages">
      <button
        className="icon-btn"
        disabled={!offset}
        aria-label="上一页"
        onClick={() => onChange(offset - pageSize)}
      >
        <ChevronLeft size={16} />
      </button>
      第 {offset / pageSize + 1} 页
      <button
        className="icon-btn"
        disabled={!more}
        aria-label="下一页"
        onClick={() => onChange(offset + pageSize)}
      >
        <ChevronRight size={16} />
      </button>
    </div>
  ) : null
}

function QuotaValue({ metric }: { metric: Metric }) {
  const unit = metric.unit === 'requests' ? '次' : metric.unit
  return (
    <div className="quota-value">
      <span>{metric.label}</span>
      {metric.percent != null && (
        <>
          <progress max="100" value={metric.percent} aria-label={metric.label} />
          <b>已用 {number(metric.percent)}%</b>
        </>
      )}
      {metric.used != null && (
        <span>
          已用 {number(metric.used)}
          {metric.total != null && ' / ' + number(metric.total)} {unit}
        </span>
      )}
      {metric.total != null && metric.used == null && (
        <span>
          总量 {number(metric.total)} {unit}
        </span>
      )}
      {metric.remaining != null && (
        <span>
          剩余 {number(metric.remaining)} {unit}
        </span>
      )}
      {metric.reset_at != null && <small>{ledgerTime(metric.reset_at)} 重置</small>}
    </div>
  )
}

const pageSize = 15
const periods = [
  { label: '今天', days: 1 },
  { label: '近 7 天', days: 7 },
  { label: '近 30 天', days: 30 },
  { label: '全部', days: 0 },
]

export function Usage() {
  const { actions, nodes, launch, snapshot, switchTo } = useDashboard()
  const [channel, setChannel] = useState<'sessions' | 'gateway'>('sessions')
  const canChoose =
    snapshot.node.role === 'hub' &&
    ['telemetry.summary', 'telemetry.history'].every((id) => {
      const field = findAction(actions, id)?.capability.input_schema.properties?.channel
      return field && (!field.enum || field.enum.includes('gateway'))
    })
  const gateway = canChoose && channel === 'gateway'
  const [period, setPeriod] = useState(7)
  const [offset, setOffset] = useState(0)
  const [quotaOffset, setQuotaOffset] = useState(0)
  const [app, setApp] = useState('')
  const [source, setSource] = useState('')
  const [detail, setDetail] = useState<Detail>()
  const start = new Date()
  start.setHours(0, 0, 0, 0)
  const end = new Date(start)
  end.setDate(end.getDate() + 1)
  start.setDate(start.getDate() + 1 - period)
  const filter = {
    ...(source && { node: source }),
    ...(app && { app }),
    ...(period && { from: start.getTime() / 1000, to: end.getTime() / 1000 }),
  }
  const usageFilter = canChoose ? { ...filter, channel } : filter
  const catalog = useRead<{ providers: { id: string; name: string }[] }>(
    'provider.list',
    {},
    Boolean(gateway),
  )
  const providerName = (id: string) =>
    gateway ? (catalog.data?.providers.find((item) => item.id === id)?.name ?? id) : id
  const summary = useRead<Summary>('telemetry.summary', usageFilter)
  const history = useRead<{ records: Detail[]; has_more: boolean }>('telemetry.history', {
    ...usageFilter,
    limit: pageSize,
    offset,
  })
  const quota = useRead<{ observations: Observation[]; has_more: boolean }>(
    'telemetry.quota',
    {
      ...filter,
      limit: pageSize,
      offset: quotaOffset,
    },
    !gateway,
  )
  const entries = history.data?.records ?? []
  const observations = quota.data?.observations ?? []
  const health = useReadEach<Health>('telemetry.health', 'default').filter(
    (item) => !app || item.action.app === app,
  )
  // Live pairings and installed applications can differ from imported history.
  // Retain the selected IDs while the next filtered result is loading or empty.
  const origins = [...(summary.data?.groups ?? []), ...entries, ...(gateway ? [] : observations)]
  const apps = new Set([...actions.map((a) => a.app), ...origins.map((o) => o.app), app].filter(Boolean))
  const sources = new Set([
    ...(snapshot.node.role === 'hub' ? nodes.map((n) => n.id) : [snapshot.node.id]),
    ...origins.map((o) => o.node),
    ...(gateway ? health.flatMap(({ data }) => Object.keys(data?.gateway_pending_by_node ?? {})) : []),
    ...(source ? [source] : []),
  ])
  const current = !source || source === snapshot.node.id
  const peer = nodes.find((host) => host.id === source)
  const collect = actions.filter(
    (a) => a.capability.id === 'quota.collect' && a.instance === 'default' && (!app || a.app === app),
  )
  const nodeName = (id: string) => nodes.find((n) => n.id === id)?.name ?? id
  function resetPages() {
    setOffset(0)
    setQuotaOffset(0)
  }
  return (
    <>
      <div className="toolbar">
        {canChoose && (
          <div className="tabs" role="group" aria-label="数据来源">
            {(['sessions', 'gateway'] as const).map((key) => (
              <button
                key={key}
                aria-pressed={key === channel}
                onClick={() => {
                  setChannel(key)
                  resetPages()
                }}
              >
                {translate(key)}
              </button>
            ))}
          </div>
        )}
        <div className="tabs" role="group" aria-label="时间范围">
          {periods.map(({ label, days }) => (
            <button
              key={days}
              aria-pressed={period === days}
              onClick={() => {
                setPeriod(days)
                resetPages()
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="ml-auto flex flex-wrap gap-2">
          {(source || sources.size > 1) && (
            <select
              aria-label="筛选来源节点"
              value={source}
              onChange={(e) => {
                setSource(e.target.value)
                resetPages()
              }}
            >
              <option value="">全部来源</option>
              {[...sources].map((id) => (
                <option key={id} value={id}>
                  {nodeName(id)}
                </option>
              ))}
            </select>
          )}
          <select
            aria-label="筛选应用"
            value={app}
            onChange={(e) => {
              setApp(e.target.value)
              resetPages()
            }}
          >
            <option value="">全部应用</option>
            {[...apps].map((key) => (
              <option key={key} value={key}>
                {appName(key)}
              </option>
            ))}
          </select>
        </div>
      </div>
      {gateway ? (
        <GatewayStatus health={health} source={source} />
      ) : current ? (
        <Sync app={app} health={health} />
      ) : (
        <Notice>
          正在查看 {nodeName(source)} 的历史。
          {peer?.online ? (
            <>
              采集用量或查询实时配额需要切换到该节点。{' '}
              <button className="link" onClick={() => switchTo(peer)}>
                切换至 {peer.name}
              </button>
            </>
          ) : (
            '该来源目前未连接，无法发起采集。'
          )}
        </Notice>
      )}
      <Panel title={gateway ? '网关用量' : '用量概览'}>
        {gateway && (
          <p className="panel-note">仅统计由此中心转发、且响应中包含用量的请求。会话与导入记录单独统计。</p>
        )}
        <DataState query={summary}>
          {summary.data?.requests ? (
            <PeriodSummary data={summary.data} />
          ) : (
            <Empty title={gateway ? '所选范围暂无网关回包用量' : '所选时段暂无用量记录'}>
              {period > 0 && (
                <button
                  className="link"
                  onClick={() => {
                    setPeriod(0)
                    resetPages()
                  }}
                >
                  查看全部时间
                </button>
              )}
            </Empty>
          )}
        </DataState>
      </Panel>
      {!gateway && (
        <Panel
          title="配额观测"
          extra={
            <div className="flex flex-wrap gap-2">
              {current &&
                collect.map((action) => (
                  <button className="btn small" key={action.app} onClick={() => launch({ action })}>
                    <RefreshCw />
                    仅查询 {appName(action.app)}
                  </button>
                ))}
            </div>
          }
        >
          {current && !!collect.length && (
            <p className="panel-note">
              仅查询会显示当前配额，不写入历史。
              {collect.some((item) => findAction(actions, 'telemetry.sync', item.app)) &&
                '要写入下方历史，请在同步时勾选采集配额。'}
            </p>
          )}
          <DataState query={quota} empty={!observations.length ? '暂无配额观测' : ''}>
            <Table columns={['观测时间', '来源', '状态', '配额窗口']}>
              {observations.map((row) => (
                <tr key={JSON.stringify([row.node, row.app, row.id])}>
                  <td className="mono">{ledgerTime(row.at)}</td>
                  <td>
                    <span className="stack">
                      <strong>
                        {appName(row.app)} · {translate(row.provider)}
                      </strong>
                      <small>{nodeName(row.node)}</small>
                    </span>
                  </td>
                  <td>
                    <Badge status={row.status} />
                  </td>
                  <td>
                    {row.metrics.length
                      ? row.metrics.map((m, i) => <QuotaValue metric={m} key={i} />)
                      : '—'}
                  </td>
                </tr>
              ))}
            </Table>
          </DataState>
          <Pages offset={quotaOffset} more={quota.data?.has_more} onChange={setQuotaOffset} />
        </Panel>
      )}
      <Panel title="请求记录">
        <DataState query={history} empty={!entries.length ? '暂无请求记录' : ''}>
          <Table
            columns={[
              '时间',
              '应用 / 节点',
              '模型 / 供应商',
              '请求数',
              '输入 / 输出',
              '费用',
              '耗时 / 首 token',
              '状态码',
            ]}
          >
            {entries.map((row) => (
              <tr key={JSON.stringify([row.node, row.app, row.id])}>
                <td className="mono">
                  {ledgerTime(row.at)}
                  {row.end != null && <small className="block">按日汇总</small>}
                </td>
                <td>
                  <span className="stack">
                    <strong>{appName(row.app)}</strong>
                    <small>{nodeName(row.node)}</small>
                  </span>
                </td>
                <td>
                  <span className="stack">
                    <strong>{row.model}</strong>
                    <small title={row.provider}>
                      {[providerName(row.provider), row.effort].filter(Boolean).join(' · ')}
                    </small>
                    {(row.tier || row.tier_source || gateway) && (
                      <small>
                        档位 {row.tier || '未知'}
                        {row.tier_source && ' · 来源 ' + translate(row.tier_source)}
                      </small>
                    )}
                  </span>
                </td>
                <td>
                  {number(row.requests)}
                  {row.success_count != null && (
                    <small className="block">成功 {number(row.success_count)}</small>
                  )}
                </td>
                <td>
                  {number(row.input)} / {number(row.output)}
                  {(row.cache_read > 0 || row.cache_write > 0) && (
                    <small className="block">
                      缓存读 / 写 {number(row.cache_read)} / {number(row.cache_write)}
                    </small>
                  )}
                </td>
                <td>
                  <span className="stack" title={row.cost_usd}>
                    {money(row.cost_usd)}
                    <small>{translate(row.cost_kind)}</small>
                  </span>
                  <button className="link" onClick={() => setDetail(row)}>
                    计量明细
                  </button>
                </td>
                <td>
                  {row.avg_latency_ms != null ? (
                    <>平均 {row.avg_latency_ms} ms</>
                  ) : (
                    <>
                      {row.latency_ms != null ? row.latency_ms + ' ms' : '—'} /{' '}
                      {row.first_token_ms != null ? row.first_token_ms + ' ms' : '—'}
                    </>
                  )}
                </td>
                <td>{row.status_code ?? '—'}</td>
              </tr>
            ))}
          </Table>
        </DataState>
        <Pages offset={offset} more={history.data?.has_more} onChange={setOffset} />
      </Panel>
      {detail && <Measurement row={detail} close={() => setDetail(undefined)} />}
    </>
  )
}
