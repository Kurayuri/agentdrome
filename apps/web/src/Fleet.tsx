import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ArrowUpRight, Clock3, RefreshCw } from 'lucide-react'
import { appName, roleName, type Host } from './contracts'
import { useDashboard } from './dashboard'
import { ServiceHealth, ServiceHistory, serviceFor, type Service } from './FleetService'
import { Badge, Modal, Notice, Panel, Pending, Table, time, translate } from './ui'
import './fleet.css'

interface Entry {
  kind: 'runtime' | 'account'
  app: string
  instance: string
  subject: string
  status: string
  warning: boolean
}

interface Contract {
  state: 'ready' | 'disabled' | 'unavailable'
  versions: number[]
}

interface Comparison {
  host_match: boolean | null
  total: number
  truncated: boolean
  changes: { target: string; hub: Contract | null; node: Contract | null }[]
}

interface Row {
  node: Host
  mode: 'live' | 'historical' | 'unknown' | 'restricted'
  observation?: {
    at: number
    entries: Entry[]
    partial: boolean
    host_version?: string | null
    public_targets?: number | null
    service?: Service | null
  } | null
  comparison?: Comparison | null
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

function observed(row?: Row) {
  return row?.mode === 'live' || row?.mode === 'historical' ? row.observation : undefined
}

// A single-device installation does not use the fleet overview. Keep its
// service status next to the device facts without repeating the node table.
export function LocalService() {
  const { local } = useDashboard()
  const query = useFleet()
  const row = query.data?.nodes.find((item) => item.node.id === local.id)
  const observation = observed(row)
  const live = local.online && row?.mode === 'live' && row.node.online && !query.error && !!observation
  const service = serviceFor(local.id, observation?.service)
  if (query.isPending) return <Pending />
  return (
    <div className="fleet-local">
      <div className="stack">
        <strong>{live ? '本机服务' : observation ? '历史服务状态' : '本机服务状态未知'}</strong>
        <ServiceHealth service={service} live={live} />
        {observation && <small>观测于 {time(observation.at)}</small>}
      </div>
      {service && observation && (
        <div className="stack">
          <ServiceHistory host={local} service={service} live={live} at={observation.at} />
        </div>
      )}
      {query.error && <Notice>无法刷新本机服务状态。{query.error.message}</Notice>}
    </div>
  )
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

function declaration(contract: Contract | null) {
  if (!contract) return '未声明'
  const status = { ready: '已启用', disabled: '已停用', unavailable: '不可用' }
  return [status[contract.state], ...contract.versions.map((v) => 'v' + v)].join(' ')
}

function Differences({ row, live }: { row: Row; live: boolean }) {
  const [open, setOpen] = useState(false)
  const diff = row.comparison
  if (!diff) return null
  if (!diff.total) return <small>{live ? '公开声明一致' : '历史声明一致'}</small>
  return (
    <>
      <button className="link fleet-compare" onClick={() => setOpen(true)}>
        {live ? '公开能力差异' : '历史能力差异'} {diff.total} 项
      </button>
      {open && (
        <Modal
          title={row.node.name + ' · 公开能力差异'}
          detail={`${live ? '实时观测' : '仅历史记录'} · ${time(row.observation?.at)}`}
          onClose={() => setOpen(false)}
        >
          <div className="modal-body">
            <small>
              按能力、应用和实例比较公开声明，星号表示不限范围。接口版本独立于宿主版本，停用的能力可能是节点的主动选择。
            </small>
            <Table columns={['能力 / 应用 / 实例', '当前中心', live ? '此节点' : '此节点（历史）']}>
              {diff.changes.map((change) => (
                <tr key={change.target}>
                  <td className="mono wrap">{change.target}</td>
                  <td>{declaration(change.hub)}</td>
                  <td>{declaration(change.node)}</td>
                </tr>
              ))}
            </Table>
            {diff.truncated && (
              <small>
                共 {diff.total} 项差异，仅显示前 {diff.changes.length} 项。
              </small>
            )}
          </div>
          <footer>
            <button className="btn" onClick={() => setOpen(false)}>
              关闭窗口
            </button>
          </footer>
        </Modal>
      )}
    </>
  )
}

export function FleetPanel({ query }: { query: ReturnType<typeof useFleet> }) {
  const { local, nodes, switchTo } = useDashboard()
  const rows = query.data?.nodes ?? []
  const apps = [...new Set(rows.flatMap((row) => observed(row)?.entries.map((item) => item.app) ?? []))]
  const label = query.isFetching ? '正在核实' : '最近检查 ' + time(query.data?.at)
  return (
    <Panel
      className="fleet-panel"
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
        <Table columns={['节点', '服务连接', '最近观测', ...apps.map(appName), '操作']}>
          {nodes.map((host) => {
            const row = rows.find((item) => item.node.id === host.id)
            const observation = observed(row)
            const service = serviceFor(host.id, observation?.service)
            const online = host.online && (row?.node.online ?? true)
            const live = online && !query.error && row?.mode === 'live' && !!observation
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
                    {row && observation && <Differences row={row} live={live} />}
                  </span>
                </td>
                <td>
                  <span className="stack">
                    <Badge status={online ? 'online' : 'offline'} />
                    {observation && <ServiceHealth service={service} live={live} />}
                    {observation && (
                      <small className="wrap">
                        {live ? '宿主' : '历史宿主'}
                        {observation.host_version ? ' ' + observation.host_version : '版本未报告'}
                        {row?.comparison?.host_match === false && ' · 与中心不同'}
                      </small>
                    )}
                  </span>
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
                  <div className="stack items-start">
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
                    {service && observation && (
                      <ServiceHistory host={host} service={service} live={live} at={observation.at} />
                    )}
                  </div>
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
