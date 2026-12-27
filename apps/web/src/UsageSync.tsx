import { RefreshCw } from 'lucide-react'
import { appName, record } from './contracts'
import { collectors, optionalCollector, usageConflict } from './applications'
import { useDashboard, type useReadEach } from './dashboard'
import { Notice, Panel, Table, number, time, translate } from './ui'

interface UsageProgress {
  checkpoint?: { source_id?: string; collector?: { id?: string } }
  scanning?: boolean
  interrupted?: boolean
  started?: number
  rescan_required?: boolean
  coverage?: string
  managed_profiles?: number | null
  last_success?: number | null
  last_error?: string | null
  has_more?: boolean | null
  remaining?: number | null
  deferred?: number | null
}

export interface Health {
  usage?: UsageProgress | null
  usage_available?: boolean
  quota_available?: boolean
  pending: number
  paused?: number
  staged?: number
  quarantined?: number
  gateway_pending?: number
  gateway_pending_by_node?: Record<string, number>
  gateway_incompatible_nodes?: string[]
  last_success?: number
  last_error?: string
  scheduled: boolean
  scheduled_usage?: boolean
  schedule_paused?: boolean
  quota: boolean
  seconds?: number
}

type StatusRows = ReturnType<typeof useReadEach<Health>>

// Unprocessed records, deferred sources and outbox batches have different units.
// The first two share a wire format across sync replies and usage health.
function backlog(usage: unknown) {
  if (!record(usage)) return ''
  const { remaining, has_more, deferred } = usage
  const items: string[] = []
  if (typeof remaining === 'number' && remaining > 0) {
    items.push(number(remaining) + ' 条用量待入账')
  } else if (has_more === true) {
    items.push('还有用量待入账')
  }
  if (typeof deferred === 'number' && deferred > 0) {
    items.push(number(deferred) + ' 个来源延后采集')
  }
  return items.join('，')
}

export function syncGuidance(result: unknown) {
  if (!record(result) || !record(result.usage) || result.usage.status === 'disabled') return ''
  const usage = result.usage
  if (typeof usage.quarantined === 'number' && usage.quarantined > 0)
    return '已保留 ' + number(usage.quarantined) + ' 条冲突记录。其他记录继续入账，请在本机核对冲突。'
  if (usage.error === 'usage_ingest_conflict')
    return '账本中已有同一请求的不同计数。已暂停该应用的用量同步，请核对旧账记录。'
  const left = backlog(usage)
  const empty = usage.status === 'ok' && usage.records === 0 ? '本次没有采集到新的用量记录。' : ''
  if (left) return empty + left + '。请稍后再次同步。'
  if (empty) return empty + '可切换到全部时间查看历史，或检查当前节点的会话来源。'
  return ''
}

const coverageLabels: Record<string, string> = {
  complete: '受管目录已核对',
  partial: '部分受管目录未能采集',
  roots_only: '旧版目录清单，缺少归属依据',
  unavailable: '目录发现不可用，仅扫描默认目录',
  default_only: '仅扫描默认目录',
}

function UsageState({ data, app, plugin }: { data?: Health; app: string; plugin?: string }) {
  if (!data) return <>—</>
  const { usage } = data
  if (data.usage_available === false) {
    return (
      <span className="stack">
        当前无用量来源
        {usage?.last_success != null && <small>历史采集 {time(usage.last_success)}</small>}
      </span>
    )
  }
  // Legacy health reports success for either quota or usage. It cannot prove
  // that the node has collected any sessions.
  if (!usage) {
    return (
      <span className="stack">
        用量状态未知
        {data.last_success != null && <small>最近采集（含配额） {time(data.last_success)}</small>}
      </span>
    )
  }
  const left = backlog(usage)
  // A binding may have changed since the most recent committed scan.
  const extra = optionalCollector(app, usage.checkpoint?.collector?.id ?? plugin)
  return (
    <span className="stack">
      {usage.last_success != null
        ? time(usage.last_success)
        : usage.last_error || left
          ? '暂无成功记录'
          : '尚未采集用量'}
      {usage.scanning && <small>扫描中{usage.started ? ' · ' + time(usage.started) + ' 开始' : ''}</small>}
      {usage.interrupted && <small>上次扫描可能中断，请再次同步以继续</small>}
      {usage.rescan_required && <small>来源或代际已变化，需要重新扫描</small>}
      {usage.coverage && coverageLabels[usage.coverage] && (
        <small>
          {extra && usage.coverage === 'partial' ? '部分默认会话无法核实' : coverageLabels[usage.coverage]}
          {!extra && usage.managed_profiles != null && ' · ' + number(usage.managed_profiles) + ' 个受管目录'}
        </small>
      )}
      {usage.checkpoint?.collector?.id && (
        <small>上次入账来源 · {usage.checkpoint.collector.id}</small>
      )}
      {left && <small>{left}</small>}
    </span>
  )
}

function lastError(data?: Health) {
  const errors = new Set([data?.usage?.last_error, data?.last_error])
  return (
    [...errors]
      .map((code) => (code === 'hub_binding_changed' ? '中心配对已变化' : code && translate(code)))
      .filter(Boolean)
      .join('，') || '—'
  )
}

export function GatewayStatus({ health, source }: { health: StatusRows; source: string }) {
  const hub = useDashboard().snapshot.node.role === 'hub'
  const alerts: string[] = []
  for (const { action, data, error } of health) {
    const app = appName(action.app)
    if (error) {
      alerts.push(app + ' 无法读取入账状态。' + error.message)
      continue
    }
    const byNode = data?.gateway_pending_by_node
    const pending = source && byNode ? byNode[source] : data?.gateway_pending
    if (pending != null && pending > 0) {
      const scope = source && !byNode ? '全部来源' : ''
      alerts.push(app + ' ' + scope + '有 ' + number(pending) + ' 条网关记录待入账。')
      if (data?.gateway_incompatible_nodes?.some((node) => !source || source === node)) {
        alerts.push('账本未确认新版计量字段，已保留原始批次。请升级' + (hub ? '中心' : '当前设备的') + '账本插件。')
      }
    }
  }
  if (!alerts.length) return null
  return (
    <Notice>
      {alerts.join(' ')} 汇总只含已入账的请求，待入账数量不受时间筛选影响。
      {hub && '中心仅为仍配对的来源节点和本机重试入账。'}
    </Notice>
  )
}

function ScheduleState({ data }: { data?: Health }) {
  if (!data || data.scheduled == null) return <>—</>
  if (data.schedule_paused) return <>已暂停</>
  if (!data.scheduled) return <>未开启</>
  return (
    <span className="stack">
      {data.quota ? (data.scheduled_usage === false ? '仅配额' : '用量与配额') : '仅用量'}
      {!!data.seconds && <small>每 {number(data.seconds)} 秒</small>}
    </span>
  )
}

export function Sync({ app, health, inSettings }: { app: string; health: StatusRows; inSettings?: boolean }) {
  const { actions, conflicts, launch, local, snapshot } = useDashboard()
  const discoversSources = snapshot.groups?.some((g) => g.members.includes('usage.collect')) ||
    actions.some((a) => a.capability.id === 'usage.collect')
  const collector = (app: string) => collectors(actions, app).usage
  const tasks = actions
    .filter(
      (a) => a.app && a.capability.id === 'telemetry.sync' && a.instance === 'default' && (!app || a.app === app),
    )
    .flatMap((action) => {
      const status = health.find((row) => row.action.app === action.app)?.data
      // A retained outbox advertises health/sync even after uninstall.
      // Never offer an unrelated quota refresh while health is loading.
      const { usage, nativeQuota, optional } = collectors(actions, action.app)
      const resolved = discoversSources || usageConflict(conflicts, action.app)
      const quotaOnly = status?.usage_available === false || (resolved && !usage)
      const usageOnly = status?.quota_available === false || (resolved && !nativeQuota)
      if (quotaOnly && usageOnly) return []
      const fixed = quotaOnly || usageOnly
      return [{ action, quotaOnly, usageOnly, fixed, optional }]
    })
  if (!tasks.length && !health.length) return null
  const needsRetry = health.some(
    ({ data, error }) => !error && !data?.usage?.last_error && backlog(data?.usage),
  )
  return (
    <Panel
      title="采集与同步"
      extra={
        <div className="flex flex-wrap gap-2">
          {tasks.map(({ action, quotaOnly, fixed }) => (
            <button
              className="btn small"
              key={action.app}
              onClick={() =>
                launch({
                  action,
                  title: (quotaOnly ? '查询配额 ' : '同步 ') + appName(action.app),
                  ...(fixed && { fixed: true, input: { usage: !quotaOnly, quota: quotaOnly } }),
                })
              }
            >
              <RefreshCw />
              {quotaOnly ? '查询配额' : '同步'} {appName(action.app)}
            </button>
          ))}
        </div>
      }
    >
      {!!tasks.length && (
        <p className="panel-note">
          “刷新”只读取账本。要采集当前节点的会话用量，请点击对应应用的同步按钮，预览后确认。
          {tasks.some(({ optional, quotaOnly }) => optional && !quotaOnly) &&
            '可选会话采集器仅读取对应应用的默认目录，不核实登录。'}
          {needsRetry && <strong>请再次同步以继续采集。</strong>}
          {tasks.some((t) => !t.fixed) && '手动同步默认不查询配额，勾选后可能访问官方服务。'}
          {tasks.some((t) => t.quotaOnly) && '只有配额来源的应用需单独确认查询，可能访问官方服务。'}
          {!inSettings && local.id === snapshot.node.id && (
            <a className="link" href="#settings">
              设置定时采集
            </a>
          )}
        </p>
      )}
      {health.length > 0 && (
        <Table columns={['应用', '用量采集', '等待上报', '定时采集', '最近错误']}>
          {health.map(({ action, data, error }) => (
            <tr key={action.app}>
              <td>
                <span className="stack">
                  {appName(action.app)}
                  {collector(action.app) && <small>{collector(action.app)?.plugin}</small>}
                </span>
              </td>
              <td>
                {usageConflict(conflicts, action.app) ? '需核对绑定' : (
                  <UsageState data={error ? undefined : data} app={action.app} plugin={collector(action.app)?.plugin} />
                )}
              </td>
              <td>
                {number(data?.pending)}
                {!!data?.staged && <small className="block">{number(data.staged)} 批待本机入账</small>}
                {!!data?.quarantined && (
                  <small className="block">{number(data.quarantined)} 条冲突待核对</small>
                )}
                {!!data?.paused && <small className="block">其中 {number(data.paused)} 批暂停</small>}
              </td>
              <td>
                <ScheduleState data={error ? undefined : data} />
              </td>
              <td className="wrap">{error?.message || lastError(data)}</td>
            </tr>
          ))}
        </Table>
      )}
      {health.map(({ action, data }) => {
        if (!data?.quarantined) return null
        const inspect = actions.find((a) => a.app === action.app && a.capability.id === 'telemetry.conflicts')
        const retry = actions.find((a) => a.app === action.app && a.capability.id === 'telemetry.retry')
        return (
          <div key={action.app} className="flex flex-wrap items-center gap-3">
            <span>
              {appName(action.app)} 已隔离 {number(data.quarantined)} 条记录。
            </span>
            {inspect && (
              <button className="link" onClick={() => launch({ action: inspect })}>
                核对冲突
              </button>
            )}
            {retry && (
              <button className="link" onClick={() => launch({ action: retry })}>
                重试原记录
              </button>
            )}
          </div>
        )
      })}
      {health.some(({ data }) => data?.paused) && (
        <Notice>暂停的批次仍保留在本机。恢复原中心配对后可继续上报，请先核对中心身份。</Notice>
      )}
    </Panel>
  )
}
