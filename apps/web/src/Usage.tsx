import { useState } from 'react'
import type { Provider } from './Accounts'
import { QuotaPanel, QuotaValue } from './QuotaPanel'
import { quotaInput, type Filters as QuotaFilters, type Observation } from './quota'
import { QuoteBreakdown, type Attribution, type Quote } from './Metering'
import { RefreshCw } from 'lucide-react'
import { Pages, pageSize } from './UsagePages'
import { UsageFilters, type UsageFilter } from './UsageFilters'
import { Reconciliation } from './Reconciliation'
import { accepts, channels, gatewayNote, instanceLabel, usageActions } from './ledger/usage'
import { appName, findAction } from './contracts'
import { applicationIds, promptModel, sessionLabels, sourceName } from './applications'
import { PromptGroups } from './SourceInfo'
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
  unknown_token_requests?: number
}
interface Summary extends Totals {
  prompt_model_groups?: number
  mapped_accounts?: (Totals & { alias: string })[]
  groups: (Totals & { app: string; node: string; model: string })[]
}
export interface Detail extends Counts {
  account_alias?: string
  metadata_v2?: Attribution
  quote_v2?: Quote
  revision?: number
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

function gatewayProviderName(row: Detail, providers?: Provider[]) {
  const meta = row.metadata_v2
  if (!meta?.provider_revision || meta.provider_ref !== row.provider) return row.provider
  // A catalog edit can reuse the ID for a different name or account.
  const match = providers?.find(
    (p) =>
      p.id === row.provider &&
      p.app === row.app &&
      !!meta.account_ref &&
      p.account_id === meta.account_ref &&
      Number.isSafeInteger(p.revision) &&
      String(p.revision) === meta.provider_revision,
  )
  return match?.name ?? `${row.provider} · 修订 ${meta.provider_revision}`
}

export function Measurement({
  row,
  close,
  formatTime = ledgerTime,
}: {
  row: Detail
  close: () => void
  formatTime?: (at: number) => string
}) {
  const meta = row.metadata_v2
  const quote = row.quote_v2
  const measured = meta?.tokens_known !== false
  const fields = [
    ['记录 ID', row.id],
    ['节点 ID', row.node],
    ['数据来源', sourceName(row.source)],
    ['来源 ID', row.source],
    ['计数单位', promptModel(row) ? '提示词 × 模型（每轮可能包含多次调用）' : undefined],
    ['事件修订', row.revision?.toString()],
    ['来源引用', meta?.source_ref],
    ['客户端实例', instanceLabel(meta?.instance)],
    ['账号引用', meta?.account_ref ?? '未知'],
    ['报表分组', row.account_alias],
    ['身份依据', translate(meta?.evidence ?? 'unknown')],
    ['供应商 ID', meta?.provider_ref ?? row.provider],
    ['供应商修订', meta?.provider_revision],
    ['配置修订', meta?.config_revision],
    ['关联标识', meta?.request_id],
    ['请求结果', meta?.outcome && translate(meta.outcome)],
    ['模型', row.model],
    ['请求模型', row.request_model],
    ['响应模型', meta?.response_model],
    ['推理强度', row.effort],
    ['请求档位', meta?.request_tier],
    ['响应档位', meta?.response_tier],
    ['计价模型', quote?.model ?? row.pricing_model ?? (row.cost_kind === 'estimate' ? row.model : undefined)],
    ['服务档位', row.tier ?? '未知'],
    ['档位来源', row.tier_source && translate(row.tier_source)],
    ['未缓存输入 / 输出', measured ? number(row.input) + ' / ' + number(row.output) : '未返回计量'],
    ['缓存读取 / 写入', measured ? number(row.cache_read) + ' / ' + number(row.cache_write) : '未知'],
    ['费用（美元）', row.cost_usd ?? '未知'],
    ['计价方式', translate(row.cost_kind)],
    ['汇总截止时间（不含）', row.end != null ? formatTime(row.end) : undefined],
  ]
  return (
    <Modal title="计量明细" detail={appName(row.app) + ' · ' + formatTime(row.at)} onClose={close}>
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
        {quote && <QuoteBreakdown quote={quote} />}
      </div>
    </Modal>
  )
}

function PeriodSummary({ data }: { data: Summary }) {
  const models = new Map<string, number>()
  const countLabel = data.prompt_model_groups ? '计量总数' : '请求数'
  for (const item of data.groups) models.set(item.model, (models.get(item.model) ?? 0) + item.requests)
  const rows = [...models.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6)
  return (
    <>
      <div className="counts">
        <div>
          {countLabel}<strong>{number(data.requests)}</strong>
        </div>
        <div>
          输入 / 输出 Token
          <strong>
            {data.unknown_token_requests === data.requests
              ? '—'
              : number(data.input) + ' / ' + number(data.output)}
          </strong>
        </div>
        <div>
          缓存读取 / 写入
          <strong>
            {data.unknown_token_requests === data.requests
              ? '—'
              : number(data.cache_read) + ' / ' + number(data.cache_write)}
          </strong>
        </div>
        <div>
          已知费用
          <strong title={data.unknown_requests === data.requests ? undefined : data.cost_usd}>
            {data.unknown_requests === data.requests ? '—' : money(data.cost_usd)}
          </strong>
        </div>
      </div>
      <PromptGroups count={data.prompt_model_groups} />
      {!!data.mapped_accounts?.length && (
        <Table columns={['映射账号', countLabel, '已知费用', '费用未知']}>
          {data.mapped_accounts.map((a) => (
            <tr key={a.alias}>
              <td>{a.alias}</td>
              <td>{number(a.requests)}</td>
              <td>{a.requests === a.unknown_requests ? '—' : money(a.cost_usd)}</td>
              <td>{number(a.unknown_requests)}</td>
            </tr>
          ))}
        </Table>
      )}
      <div className="bars">
        {rows.map(([model, count]) => (
          <div key={model}>
            <span>{model || '未知模型'}</span>
            <progress value={count} max={data.requests} aria-label={model + (data.prompt_model_groups ? ' 计量占比' : ' 请求占比')} />
            <b>{number(count)}</b>
          </div>
        ))}
      </div>
      <p className="panel-note">
        按{countLabel}显示前六个模型。
        {!!data.unknown_token_requests && (
          <>有 {number(data.unknown_token_requests)} 次请求未返回计量，Token 合计只含已测量记录。</>
        )}
        {data.unknown_requests === data.requests ? (
          '当前记录均无可用费用数据。'
        ) : (
          <>
            已记录 <span title={data.recorded_usd}>{money(data.recorded_usd)}</span>，估算{' '}
            <span title={data.estimated_usd}>{money(data.estimated_usd)}</span>。
            {data.unknown_requests > 0 && (
              <>另有 {number(data.unknown_requests)} {data.prompt_model_groups ? '条计量' : '次请求'}费用未知。</>
            )}
          </>
        )}
      </p>
    </>
  )
}

const periods = [
  { label: '今天', days: 1 },
  { label: '近 7 天', days: 7 },
  { label: '近 30 天', days: 30 },
  { label: '全部', days: 0 },
]

export function Usage() {
  const { actions, nodes, launch, snapshot, local, switchTo } = useDashboard()
  const [channel, setChannel] = useState<'sessions' | 'gateway'>('sessions')
  const { gateway: canChoose, reprice, compare, exclude } = usageActions(actions, snapshot.node.id === local.id)
  const gateway = channel === 'gateway'
  const lostChannel = gateway && !canChoose
  const [period, setPeriod] = useState(7)
  const [offset, setOffset] = useState(0)
  const [quotaOffset, setQuotaOffset] = useState(0)
  const [app, setApp] = useState('')
  const [source, setSource] = useState('')
  const [selectedSource, setSelectedSource] = useState('')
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
  const [tools, setTools] = useState<'filters' | 'audit'>()
  const [saved, setSaved] = useState<{ scope: string; fields: UsageFilter }>()
  const supportsFilters = ['telemetry.history', 'telemetry.summary'].every(
    (id) => findAction(actions, id)?.capability.input_schema.properties?.account_map,
  )
  const exactSource = !gateway && ['telemetry.history', 'telemetry.summary'].every(
    (id) => findAction(actions, id)?.capability.input_schema.properties?.source,
  )
  const meter = exactSource ? selectedSource : ''
  const lostSourceFilter = !!selectedSource && !gateway && !exactSource
  const reportScope = JSON.stringify([snapshot.node.id, findAction(actions, 'telemetry.summary')?.plugin])
  const advanced = supportsFilters && saved?.scope === reportScope ? saved.fields : {}
  const usageFilter = { ...filter, ...advanced, ...(canChoose && { channel }), ...(meter && { source: meter }) }
  const page = { ...usageFilter, limit: pageSize, offset }
  const canReprice = reprice && (!gateway || channels(reprice.capability.input_schema.properties?.channel)) &&
    accepts(reprice, page)
  const auditPage = { ...filter, limit: pageSize, offset: 0 }
  const canCompare = !!compare && accepts(compare, auditPage)
  const canExclude = !!exclude && accepts(exclude, auditPage)
  const canAudit = canCompare || canExclude
  const catalog = useRead<{ providers: Provider[] }>('provider.list', {}, gateway && canChoose)
  const canRead = !lostChannel && !lostSourceFilter
  const summary = useRead<Summary>('telemetry.summary', usageFilter, canRead)
  const history = useRead<{ records: Detail[]; has_more: boolean }>('telemetry.history', page, canRead)
  const [quotaSelection, setQuotaSelection] = useState<{ scope: string; fields: QuotaFilters }>()
  const quotaScope = JSON.stringify([snapshot.node.id, source, app])
  const quotaFilter = quotaSelection?.scope === quotaScope ? quotaSelection.fields : {}
  const accountNode = source || (nodes.length === 1 ? snapshot.node.id : '')
  const quota = useRead<{ observations: Observation[]; has_more: boolean }>(
    'telemetry.quota',
    {
      ...filter,
      limit: pageSize,
      offset: quotaOffset,
      ...quotaInput(actions, 'telemetry.quota', quotaFilter, accountNode),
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
  const apps = new Set([
    ...(gateway ? actions.map((a) => a.app) : applicationIds(actions)),
    ...origins.map((o) => o.app), app,
  ].filter(Boolean))
  const sourcesInView = new Set([...Object.keys(sessionLabels), ...entries.map((row) => row.source), meter].filter(Boolean))
  const sources = new Set([
    ...(snapshot.node.role === 'hub' ? nodes.map((n) => n.id) : [snapshot.node.id]),
    ...origins.map((o) => o.node),
    ...(gateway ? health.flatMap(({ data }) => Object.keys(data?.gateway_pending_by_node ?? {})) : []),
    ...(source ? [source] : []),
  ])
  const current = !source || source === snapshot.node.id
  const peer = nodes.find((host) => host.id === source)
  // Legacy collection can only query the current native login. Never present
  // it as an action on a filtered account, target, or provider.
  const collect = Object.keys(quotaFilter).length
    ? []
    : actions.filter(
        (a) =>
          a.capability.id === 'quota.collect' &&
          a.capability.effect === 'refresh' &&
          a.instance === 'default' &&
          (!app || a.app === app),
      )
  const nodeName = (id: string) => nodes.find((n) => n.id === id)?.name ?? id
  function resetPages() {
    setOffset(0)
    setQuotaOffset(0)
  }
  if (lostChannel) return (
    <Notice>
      当前账本已不支持单独查询网关用量，已暂停读取。
      <button className="link" onClick={() => { setChannel('sessions'); resetPages() }}>返回本地会话与导入</button>
    </Notice>
  )
  if (lostSourceFilter) return (
    <Notice>
      当前账本已不支持计量来源筛选，已暂停读取。
      <button className="link" onClick={() => { setSelectedSource(''); setOffset(0) }}>清除计量来源筛选</button>
    </Notice>
  )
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
          {exactSource && (
            <select
              aria-label="筛选计量来源"
              value={meter}
              onChange={(event) => {
                setSelectedSource(event.target.value)
                setOffset(0)
              }}
            >
              <option value="">全部计量来源</option>
              {[...sourcesInView].map((name) => (
                <option key={name} value={name}>{sourceName(name)}</option>
              ))}
            </select>
          )}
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
      {!gateway && (
        <div className="flex flex-wrap items-center gap-2 muted">
          <a className="link" href="#nodes">查看节点应用能力</a>
          <small>可查历史的应用不一定已安装采集器。</small>
          {meter && (
            <small>仅筛选用量与费用 · {meter}。配额与核账范围不变，已压缩的日汇总不再区分原始来源。</small>
          )}
        </div>
      )}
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
      <Panel
        title={gateway ? '网关用量' : '用量概览'}
        extra={
          <div className="flex flex-wrap gap-2">
            {supportsFilters && (
              <button className="btn small" onClick={() => setTools('filters')}>
                筛选与账号映射{Object.keys(advanced).length ? ' · 已应用' : ''}
              </button>
            )}
            {canAudit && (
              <button className="btn small" onClick={() => setTools('audit')}>
                核账与排除原因
              </button>
            )}
          </div>
        }
      >
        {gateway && (
          <p className="panel-note">
            {gatewayNote(snapshot.node.role)}同一请求可能同时出现在会话与网关中，两侧不能相加。缺少计量时费用未知。
            {snapshot.node.id !== local.id && '补价需在该设备的本地控制台操作。'}
          </p>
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
        <QuotaPanel
          key={JSON.stringify([quotaScope, quotaFilter])}
          app={app}
          source={source}
          accountNode={accountNode}
          history={observations}
          filter={quotaFilter}
          apply={(fields) => {
            setQuotaSelection({ scope: quotaScope, fields })
            setQuotaOffset(0)
          }}
        />
      )}
      {!gateway && (
        <Panel
          title="配额观测"
          extra={
            <div className="flex flex-wrap gap-2">
              {current &&
                collect.map((action) => (
                  <button className="btn small" key={action.app} onClick={() => launch({ action })}>
                    <RefreshCw />
                    仅查 {appName(action.app)} 当前登录
                  </button>
                ))}
            </div>
          }
        >
          {current && !!collect.length && (
            <p className="panel-note">
              此处仅查询当前原生登录，不写入历史。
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
                      {row.target_v2 && (
                        <>
                          <small>目标 · {row.target_v2.id}</small>
                          {row.target_v2.account_ref && <small>账号 · {row.target_v2.account_ref}</small>}
                          <small title={row.target_v2.revision}>
                            修订 · {row.target_v2.revision.slice(0, 12)}
                          </small>
                        </>
                      )}
                    </span>
                  </td>
                  <td>
                    <Badge status={row.status} />
                  </td>
                  <td>
                    {row.metrics.length ? row.metrics.map((m, i) => <QuotaValue metric={m} key={i} />) : '—'}
                  </td>
                </tr>
              ))}
            </Table>
          </DataState>
          <Pages offset={quotaOffset} more={quota.data?.has_more} onChange={setQuotaOffset} />
        </Panel>
      )}
      <Panel
        title="请求记录"
        extra={
          reprice && canReprice &&
          entries.some(
            (row) => !row.end && row.cost_kind === 'unknown' && row.metadata_v2?.tokens_known !== false,
          ) && (
            <button
              className="btn small"
              onClick={() =>
                launch({
                  action: reprice,
                  title: '补齐本页未知费用',
                  input: page,
                  fixed: true,
                })
              }
            >
              补齐本页费用
            </button>
          )
        }
      >
        {reprice && !canReprice && <p className="panel-note">
          当前补价插件不支持{meter ? '计量来源筛选' : '当前通道或筛选条件'}，已停用本页补价。
        </p>}
        <DataState query={history} empty={!entries.length ? '暂无请求记录' : ''}>
          <Table
            columns={[
              '时间',
              '应用 / 节点',
              '模型 / 供应商',
              entries.some(promptModel) ? '计量总数' : '请求数',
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
                    {!gateway && row.source && <small title={row.source}>{sourceName(row.source)}</small>}
                    {row.account_alias && <small>{row.account_alias}</small>}
                  </span>
                </td>
                <td>
                  <span className="stack">
                    <strong>{row.model}</strong>
                    <small title={row.provider}>
                      {[
                        gateway ? gatewayProviderName(row, catalog.data?.providers) : row.provider,
                        row.effort,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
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
                  {promptModel(row) && <small className="block">提示词 × 模型</small>}
                  {row.success_count != null && (
                    <small className="block">成功 {number(row.success_count)}</small>
                  )}
                </td>
                <td>
                  {row.metadata_v2?.tokens_known === false
                    ? '未返回计量'
                    : number(row.input) + ' / ' + number(row.output)}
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
                <td>
                  {row.status_code ?? '—'}
                  {row.metadata_v2?.outcome && (
                    <small className="block">{translate(row.metadata_v2.outcome)}</small>
                  )}
                </td>
              </tr>
            ))}
          </Table>
        </DataState>
        <Pages offset={offset} more={history.data?.has_more} onChange={setOffset} />
      </Panel>
      {tools === 'filters' && supportsFilters && (
        <UsageFilters
          initial={advanced}
          rows={entries}
          nodeName={nodeName}
          onClose={() => setTools(undefined)}
          onApply={(fields) => {
            setSaved({ scope: reportScope, fields })
            setOffset(0)
            setTools(undefined)
          }}
        />
      )}
      {tools === 'audit' && canAudit && (
        <Reconciliation
          filter={filter}
          nodeName={nodeName}
          comparison={canCompare}
          excluded={canExclude}
          onClose={() => setTools(undefined)}
        />
      )}
      {detail && <Measurement row={detail} close={() => setDetail(undefined)} />}
    </>
  )
}
