import { useQuery } from '@tanstack/react-query'
import { ArrowUpRight, Clock3, RefreshCw } from 'lucide-react'
import { appName, roleName, type Host } from './contracts'
import { useDashboard } from './dashboard'
import { Badge, Notice, Panel, Pending, Table, time, translate } from './ui'
import './fleet.css'

interface Entry {
  kind: 'runtime' | 'account'
  app: string
  instance: string
  subject: string
  status: string
  warning: boolean
}

interface Row {
  node: Host
  mode: 'live' | 'historical' | 'unknown' | 'restricted'
  observation?: { at: number; entries: Entry[]; partial: boolean } | null
}

interface Report {
  at: number
  nodes: Row[]
}

export function useFleet() {
  const { api, local } = useDashboard()
  return useQuery({
    queryKey: ['fleet', local.id],
    queryFn: ({ signal }) => api.fleet<Report>(signal),
  })
}

function subject(entry: Entry) {
  if (entry.kind === 'runtime') {
    if (entry.subject === 'hub') return 'SSH Hub'
    if (entry.subject === 'daemon') return 'daemon'
    return translate(entry.subject === 'other' ? entry.instance : entry.subject)
  }
  if (entry.subject === 'hub') return 'Hub 登录'
  if (entry.subject === 'cli') return 'CLI 登录'
  if (entry.subject === 'daemon') return '原生登录'
  return '登录状态'
}

function Results({ entries, live }: { entries: Entry[]; live: boolean }) {
  if (!entries.length) return <>—</>
  return (
    <div className="fleet-states">
      {entries.map((item) => (
        <div key={item.instance + '.' + item.kind}>
          <small>
            {subject(item)}
            {item.warning && ' · 需核对'}
          </small>
          {live ? <Badge status={item.status} /> : <span className="muted">{translate(item.status)}</span>}
        </div>
      ))}
    </div>
  )
}

export function FleetPanel({ query }: { query: ReturnType<typeof useFleet> }) {
  const { local, nodes, switchTo } = useDashboard()
  const rows = query.data?.nodes ?? []
  const apps = [...new Set(rows.flatMap((row) => row.observation?.entries.map((item) => item.app) ?? []))]
  const label = query.isFetching ? '正在核实' : '最近检查 ' + time(query.data?.at)
  return (
    <Panel
      title="节点运行状态"
      extra={
        <small className="flex items-center gap-2">
          {query.isFetching ? <RefreshCw size={13} className="spin" /> : <Clock3 size={13} />}
          {label}
        </small>
      }
    >
      {query.error && <Notice>无法刷新节点状态。{query.error.message}</Notice>}
      {query.isPending ? (
        <Pending />
      ) : (
        <Table columns={['节点', '连接', '最近观测', ...apps.map(appName), '操作']}>
          {nodes.map((host) => {
            const row = rows.find((item) => item.node.id === host.id)
            const observation = row?.observation
            const online = host.online && (row?.node.online ?? true)
            const live = online && !query.error && row?.mode === 'live'
            const mode = live
              ? '实时'
              : observation
                ? '历史记录'
                : row?.mode === 'restricted'
                  ? '仅连接状态'
                  : '暂无观测'
            return (
              <tr key={host.id}>
                <td className="wrap">
                  <span className="stack">
                    <strong>
                      {host.name}
                      {local.id === host.id && ' · 本机'}
                    </strong>
                    <small>
                      {roleName(host.role)} · <span className="mono">{host.id.slice(0, 12)}</span>
                    </small>
                  </span>
                </td>
                <td>
                  <Badge status={online ? 'online' : 'offline'} />
                </td>
                <td>
                  <span className="stack">
                    <span className={live ? 'success' : 'muted'}>
                      {mode}
                      {observation?.partial && ' · 部分可用'}
                    </span>
                    {observation && <small>{time(observation.at)}</small>}
                  </span>
                </td>
                {apps.map((app) => (
                  <td key={app}>
                    <Results
                      live={live}
                      entries={observation?.entries.filter((item) => item.app === app) ?? []}
                    />
                  </td>
                ))}
                <td>
                  <button
                    className="link"
                    disabled={!live || (host.id !== local.id && local.role !== 'hub')}
                    onClick={() => {
                      switchTo(host)
                      location.hash = 'agents'
                    }}
                  >
                    进入实例 <ArrowUpRight size={14} />
                  </button>
                </td>
              </tr>
            )
          })}
        </Table>
      )}
      <p className="panel-note">
        运行实例、原生登录和插件计数仅对应本机。历史记录仅供参考。进入在线节点后，可在操作预览中核对节点和实例。
      </p>
    </Panel>
  )
}
