import { RefreshCw } from 'lucide-react'
import { appName, record } from './contracts'
import { useDashboard, type useReadEach } from './dashboard'
import { Notice, Panel, Table, number, time, translate } from './ui'

interface UsageProgress {
  last_success?: number | null
  last_error?: string | null
  has_more?: boolean | null
  remaining?: number | null
  deferred?: number | null
}

export interface Health {
  usage?: UsageProgress | null
  pending: number
  paused?: number
  gateway_pending?: number
  gateway_pending_by_node?: Record<string, number>
  last_success?: number
  last_error?: string
  scheduled: boolean
  quota: boolean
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
  if (usage.error === 'usage_ingest_conflict')
    return '账本中已有同一请求的不同计数。已暂停该应用的用量同步，请核对旧账记录。'
  const left = backlog(usage)
  const empty = usage.status === 'ok' && usage.records === 0 ? '本次没有采集到新的用量记录。' : ''
  if (left) return empty + left + '。请稍后再次同步。'
  if (empty) return empty + '可切换到全部时间查看历史，或检查当前节点的会话来源。'
  return ''
}

function UsageState({ data }: { data?: Health }) {
  if (!data) return <>—</>
  const { usage } = data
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
  return (
    <span className="stack">
      {usage.last_success != null
        ? time(usage.last_success)
        : usage.last_error || left
          ? '暂无成功记录'
          : '尚未采集用量'}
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
    }
  }
  if (!alerts.length) return null
  return (
    <Notice>
      {alerts.join(' ')} 汇总只含已入账的请求。中心会定期重试已配对节点的记录，待入账数量不受时间筛选影响。
    </Notice>
  )
}

export function Sync({ app, health }: { app: string; health: StatusRows }) {
  const { actions, launch } = useDashboard()
  const tasks = actions.filter(
    (a) => a.capability.id === 'telemetry.sync' && a.instance === 'default' && (!app || a.app === app),
  )
  if (!tasks.length && !health.length) return null
  const needsRetry = health.some(
    ({ data, error }) => !error && !data?.usage?.last_error && backlog(data?.usage),
  )
  return (
    <Panel
      title="采集与同步"
      extra={
        <div className="flex flex-wrap gap-2">
          {tasks.map((action) => (
            <button
              className="btn small"
              key={action.app}
              onClick={() =>
                launch({
                  action,
                  title: '同步 ' + appName(action.app),
                })
              }
            >
              <RefreshCw />
              同步 {appName(action.app)}
            </button>
          ))}
        </div>
      }
    >
      {!!tasks.length && (
        <p className="panel-note">
          “刷新”只读取账本。要采集当前节点的会话用量，请点击对应应用的同步按钮，预览后确认。
          {needsRetry && <strong>请再次同步以继续采集。</strong>}
          手动同步默认不查询配额，勾选后可能访问官方服务。
        </p>
      )}
      {health.length > 0 && (
        <Table columns={['应用', '用量采集', '等待上报', '定时采集', '最近错误']}>
          {health.map(({ action, data, error }) => (
            <tr key={action.app}>
              <td>{appName(action.app)}</td>
              <td>
                <UsageState data={error ? undefined : data} />
              </td>
              <td>
                {number(data?.pending)}
                {!!data?.paused && <small className="block">其中 {number(data.paused)} 批暂停</small>}
              </td>
              <td>{!data ? '—' : !data.scheduled ? '未开启' : data.quota ? '用量与配额' : '仅用量'}</td>
              <td className="wrap">{error?.message || lastError(data)}</td>
            </tr>
          ))}
        </Table>
      )}
      {health.some(({ data }) => data?.paused) && (
        <Notice>
          暂停的批次仍保留在本机。恢复原中心配对后可继续上报，请先核对中心身份。
        </Notice>
      )}
    </Panel>
  )
}
