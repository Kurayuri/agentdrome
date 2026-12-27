import { useState } from 'react'
import { applicationIds, sessionLabels, sourceName } from './applications'
import { appName, findAction } from './contracts'
import { useDashboard, useRead, useReadEach } from './dashboard'
import { PeriodSummary } from './ledger/PeriodSummary'
import { QuotaHistory, type QuotaPage } from './ledger/QuotaHistory'
import { RequestHistory, type HistoryPage } from './ledger/RequestHistory'
import type { Summary } from './ledger/records'
import { accepts, gatewayNote, usageActions } from './ledger/usage'
import { QuotaPanel } from './QuotaPanel'
import { quotaInput, type Filters as QuotaFilters } from './quota'
import { Reconciliation } from './Reconciliation'
import { DataState, Empty, Notice, Panel, translate } from './ui'
import { pageSize } from './UsagePages'
import { UsageFilters, type UsageFilter } from './UsageFilters'
import { GatewayStatus, Sync, type Health } from './UsageSync'

const periods = [
  { label: '今天', days: 1 },
  { label: '近 7 天', days: 7 },
  { label: '近 30 天', days: 30 },
  { label: '全部', days: 0 },
]

export function Usage() {
  const { actions, nodes, snapshot, local, switchTo, openManagement } = useDashboard()
  const [channel, setChannel] = useState<'sessions' | 'gateway'>('sessions')
  const {
    gateway: canChoose,
    reprice,
    compare,
    exclude,
  } = usageActions(actions, snapshot.node.id === local.id)
  const gateway = channel === 'gateway'
  const lostChannel = gateway && !canChoose
  const [period, setPeriod] = useState(7)
  const [offset, setOffset] = useState(0)
  const [quotaOffset, setQuotaOffset] = useState(0)
  const [app, setApp] = useState('')
  const [source, setSource] = useState('')
  const [selectedSource, setSelectedSource] = useState('')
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
  const totals = findAction(actions, 'telemetry.summary')
  const records = findAction(actions, 'telemetry.history')
  const readers = [totals, records]
  const supportsFilters = readers.every(
    (a) => a?.capability.input_schema.properties?.account_map?.type === 'array',
  )
  const exactSource =
    !gateway && readers.every((a) => a?.capability.input_schema.properties?.source?.type === 'string')
  const meter = exactSource ? selectedSource : ''
  const lostSourceFilter = !!selectedSource && !gateway && !exactSource
  const reportScope = JSON.stringify([snapshot.node.id, ...readers.map((a) => a?.plugin)])
  const advanced = saved?.fields ?? {}
  const usageFilter = {
    ...filter,
    ...advanced,
    ...(canChoose && { channel }),
    ...(meter && { source: meter }),
  }
  const page = { ...usageFilter, limit: pageSize, offset }
  const auditPage = { ...filter, limit: pageSize, offset: 0 }
  const canCompare = !!compare && accepts(compare, auditPage)
  const canExclude = !!exclude && accepts(exclude, auditPage)
  const canAudit = canCompare || canExclude
  // A live binding change must neither forward aliases to a new ledger nor
  // turn a filtered repricing preview into an unfiltered request.
  const lostFilters =
    Object.keys(advanced).length > 0 &&
    (saved?.scope !== reportScope ||
      !supportsFilters ||
      totals?.capability.effect !== 'read' ||
      records?.capability.effect !== 'read' ||
      !accepts(totals, usageFilter) ||
      !accepts(records, page))
  const canRead = !lostChannel && !lostSourceFilter && !lostFilters
  const summary = useRead<Summary>('telemetry.summary', usageFilter, canRead)
  const history = useRead<HistoryPage>('telemetry.history', page, canRead)
  const [quotaSelection, setQuotaSelection] = useState<{ scope: string; fields: QuotaFilters }>()
  const quotaScope = JSON.stringify([snapshot.node.id, source, app])
  const quotaFilter = quotaSelection?.scope === quotaScope ? quotaSelection.fields : {}
  const accountNode = source || (nodes.length === 1 ? snapshot.node.id : '')
  const quota = useRead<QuotaPage>(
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
  const apps = new Set(
    [
      ...(gateway ? actions.map((a) => a.app) : applicationIds(actions)),
      ...origins.map((o) => o.app),
      app,
    ].filter(Boolean),
  )
  const sourcesInView = new Set(
    [...Object.keys(sessionLabels), ...entries.map((row) => row.source), meter].filter(Boolean),
  )
  const sources = new Set([
    ...(snapshot.node.role === 'hub' ? nodes.map((n) => n.id) : [snapshot.node.id]),
    ...origins.map((o) => o.node),
    ...(gateway ? health.flatMap(({ data }) => Object.keys(data?.gateway_pending_by_node ?? {})) : []),
    ...(source ? [source] : []),
  ])
  const current = !source || source === snapshot.node.id
  const peer = nodes.find((host) => host.id === source)
  const nodeName = (id: string) => nodes.find((n) => n.id === id)?.name ?? id
  function resetPages() {
    setOffset(0)
    setQuotaOffset(0)
  }
  if (lostChannel)
    return (
      <Notice>
        当前账本已不支持单独查询网关用量，已暂停读取。
        <button
          className="link"
          onClick={() => {
            setChannel('sessions')
            resetPages()
          }}
        >
          返回本地会话与导入
        </button>
      </Notice>
    )
  if (lostSourceFilter)
    return (
      <Notice>
        当前账本已不支持计量来源筛选，已暂停读取。
        <button
          className="link"
          onClick={() => {
            setSelectedSource('')
            setOffset(0)
          }}
        >
          清除计量来源筛选
        </button>
      </Notice>
    )
  if (lostFilters)
    return (
      <Notice>
        账本或支持的筛选条件已变化，已暂停查询和补价。清除后可在当前账本重新设置筛选和账号映射。
        <button
          className="link"
          onClick={() => {
            setSaved(undefined)
            setTools(undefined)
            setOffset(0)
          }}
        >
          清除用量筛选
        </button>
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
                <option key={name} value={name}>
                  {sourceName(name)}
                </option>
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
          <a className="link" href="#nodes">
            查看节点应用能力
          </a>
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
            {openManagement &&
              <button className="btn small" onClick={() => openManagement('pricing')}>管理价格与重计价</button>}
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
            {gatewayNote(snapshot.node.role)}
            同一请求可能同时出现在会话与网关中，两侧不能相加。缺少计量时费用未知。
            {!openManagement && snapshot.node.id !== local.id && '补价需在该设备的本地控制台操作。'}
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
        <QuotaHistory
          quota={quota}
          app={app}
          current={current}
          filtered={!!Object.keys(quotaFilter).length}
          nodeName={nodeName}
          offset={quotaOffset}
          onChange={setQuotaOffset}
        />
      )}
      <RequestHistory
        key={JSON.stringify([reportScope, page])}
        gateway={gateway}
        history={history}
        nodeName={nodeName}
        page={page}
        onChange={setOffset}
        reprice={reprice}
      />
      {tools === 'filters' && supportsFilters && (
        <UsageFilters
          key={reportScope}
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
    </>
  )
}
