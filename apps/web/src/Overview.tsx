import { PairingGuide } from './PairingGuide'
import { lazy, Suspense, useState } from 'react'
import {
  ArrowUpRight,
  Boxes,
  ChevronRight,
  Cpu,
  Fingerprint,
  HardDrive,
  Monitor,
  Network,
  Power,
  RotateCcw,
  Search,
  Server,
  Square,
  Users,
  type LucideIcon,
} from 'lucide-react'
import { actionKey, appName, findAction, roleName, type Action } from './contracts'
import { FleetPanel, LocalService, useFleet } from './Fleet'
import { useAudit, useDashboard, useReadEach } from './dashboard'
import { AgentName, Badge, DataState, Empty, Notice, Panel, Pending, Table, time, translate } from './ui'

const NativeDiagnostics = lazy(() =>
  import('./NativeDiagnostics').then(({ NativeDiagnostics }) => ({ default: NativeDiagnostics })),
)
const ApplicationMatrix = lazy(() => import('./ApplicationMatrix'))

interface Runtime {
  target: string
  status: string
  pid?: number
  version?: string
}
interface Login {
  status: string
  mode?: string
  source: string
  warnings: string[]
}

const targetName = (instance: string, target?: string) =>
  target === 'hub' ? 'SSH Hub' : target === 'cli' ? 'CLI' : translate(target || instance)

function Metric({
  icon: Icon,
  title,
  count,
  total,
  page,
}: {
  icon: LucideIcon
  title: string
  count?: number
  total: number
  page: string
}) {
  return (
    <a className="metric" href={'#' + page}>
      <span className="metric-icon">
        <Icon size={20} />
      </span>
      <span className="stack">
        {title}
        <span className="measure">
          {count ?? '—'} <small>/ {total}</small>
        </span>
      </span>
    </a>
  )
}

const categories: Record<string, string> = {
  runtime: '实例管理',
  account: '账号管理',
  provider: '供应商',
  telemetry: '遥测',
  quota: '配额',
  usage: '用量',
  pricing: '计价',
  gateway: '网关',
  plugin: '插件',
}

function Coverage({ actions }: { actions: Action[] }) {
  // Count contracts, not the cartesian product of contracts and instances.
  const ids = new Set(actions.map((a) => a.capability.id))
  const groups = new Map<string, number>()
  ids.forEach((id) => {
    const key = id.split('.')[0]
    const name = Object.hasOwn(categories, key) ? categories[key] : '扩展'
    groups.set(name, (groups.get(name) || 0) + 1)
  })
  const ordered = [...groups].sort((a, b) => b[1] - a[1])
  const series = ordered.slice(0, 5)
  if (ordered.length > 5) series.push(['其他', ordered.slice(5).reduce((n, item) => n + item[1], 0)])
  const slices = series.map(([label, count], index) => ({
    label,
    count,
    size: (count * 100) / ids.size,
    color: 'var(--series-' + index + ')',
    start: (series.slice(0, index).reduce((n, entry) => n + entry[1], 0) * 100) / ids.size,
  }))
  return (
    <Panel
      title="能力分布"
      extra={
        <a className="jump" href="#plugins">
          管理插件
          <ChevronRight />
        </a>
      }
    >
      {!actions.length ? (
        <Empty title="还没有可用能力">
          <a href="#plugins">检查插件</a>
        </Empty>
      ) : (
        <div className="coverage">
          <div className="donut">
            <svg viewBox="0 0 120 120" aria-hidden="true">
              {slices.map((s) => (
                <circle
                  key={s.label}
                  cx="60"
                  cy="60"
                  r="50"
                  pathLength="100"
                  stroke={s.color}
                  strokeWidth="13"
                  fill="none"
                  strokeDasharray={Math.max(0.1, s.size - (slices.length > 1 ? 0.85 : 0)) + ' 100'}
                  strokeDashoffset={-s.start}
                  transform="rotate(-90 60 60)"
                />
              ))}
            </svg>
            <div>
              {ids.size}
              <small>可用能力</small>
            </div>
          </div>
          <ul>
            {slices.map((s) => (
              <li key={s.label}>
                <i style={{ background: s.color }} />
                {s.label}
                <b>{s.count}</b>
              </li>
            ))}
          </ul>
        </div>
      )}
    </Panel>
  )
}

function Counters({
  runtime,
  accounts,
}: {
  runtime?: (string | undefined)[]
  accounts?: (string | undefined)[]
}) {
  const {
    nodes,
    conflicts,
    snapshot: { plugins },
  } = useDashboard()
  return (
    <>
      {conflicts.length > 0 && (
        <Notice>
          有 {conflicts.length} 组能力需要选择实现。<a href="#plugins">检查插件绑定</a>
        </Notice>
      )}
      <div className="metrics">
        <Metric
          icon={Network}
          title="在线节点"
          count={nodes.filter((n) => n.online).length}
          total={nodes.length}
          page="nodes"
        />
        <Metric
          icon={Cpu}
          title="运行实例"
          count={runtime?.filter((state) => state === 'running').length}
          total={runtime?.length ?? 0}
          page="agents"
        />
        <Metric
          icon={Users}
          title="原生登录"
          count={accounts?.filter((state) => state === 'authenticated').length}
          total={accounts?.length ?? 0}
          page="accounts"
        />
        <Metric
          icon={Boxes}
          title="就绪插件"
          count={plugins.filter((p) => p.status === 'ready').length}
          total={plugins.length}
          page="plugins"
        />
      </div>
    </>
  )
}

export function Overview() {
  const { local, snapshot, nodes } = useDashboard()
  if (nodes.length > 1 && snapshot.node.id === local.id) return <FleetOverview />
  return <SingleOverview />
}

function FleetOverview() {
  const { actions, local } = useDashboard()
  const fleet = useFleet()
  const self = fleet.data?.nodes.find((row) => row.node.id === local.id)
  const entries = !fleet.error && self?.mode === 'live' ? self.observation?.entries : undefined
  return (
    <>
      <Counters
        runtime={entries?.filter((item) => item.kind === 'runtime').map((item) => item.status)}
        accounts={entries?.filter((item) => item.kind === 'account').map((item) => item.status)}
      />
      <FleetPanel query={fleet} />
      <div className="overview-grid">
        <AuditLog recent />
        <Coverage actions={actions} />
      </div>
    </>
  )
}

function SingleOverview() {
  const { actions } = useDashboard()
  const runtime = useReadEach<Runtime>('runtime.status')
  const accounts = useReadEach<Login>('account.status', 'default')
  return (
    <>
      <Counters
        runtime={runtime.some((r) => r.isPending) ? undefined : runtime.map((r) => r.data?.status)}
        accounts={accounts.some((a) => a.isPending) ? undefined : accounts.map((a) => a.data?.status)}
      />
      <div className="overview-grid">
        <Panel
          title="实例状态"
          extra={
            <a className="jump" href="#agents">
              管理实例
              <ChevronRight />
            </a>
          }
        >
          {!runtime.length ? (
            <MissingAgents />
          ) : (
            <Table compact columns={['应用', '状态', '原生登录', 'PID', '版本']}>
              {runtime.map(({ action, data, error, isPending }) => (
                <tr key={actionKey(action)}>
                  <td>
                    <AgentName app={action.app} detail={targetName(action.instance, data?.target)} />
                  </td>
                  <td>
                    {isPending ? (
                      '读取中…'
                    ) : (
                      <Badge status={error ? 'failed' : (data?.status ?? 'unknown')} />
                    )}
                  </td>
                  <td>
                    {action.instance === 'default'
                      ? translate(
                          accounts.find((a) => a.action.app === action.app)?.data?.status ?? 'unknown',
                        )
                      : '—'}
                  </td>
                  <td className="mono">{data?.pid ?? '—'}</td>
                  <td className="mono">{data?.version || '—'}</td>
                </tr>
              ))}
            </Table>
          )}
        </Panel>
        <Coverage actions={actions} />
      </div>
      <AuditLog recent />
    </>
  )
}

function MissingAgents() {
  return (
    <Empty title="尚未发现 Agent 实例" icon={Cpu}>
      <a href="#plugins">查看插件与绑定</a>
    </Empty>
  )
}

export function Agents() {
  const { actions, launch, openManagement } = useDashboard()
  const runtime = useReadEach<Runtime>('runtime.status')
  const accounts = useReadEach<Login>('account.status')
  if (!runtime.length && !openManagement)
    return (
      <div className="panel">
        <MissingAgents />
      </div>
    )
  return (
    <div className="card-grid">
      {openManagement && (
        <Panel title="受管实例">
          <p className="panel-note">为 Codex 选择工作区和账号，启动独立进程或重新连接运行中的实例。</p>
          <div className="toolbar px-5 pb-3">
            <button className="btn primary small" onClick={() => openManagement('instances')}>管理受管实例</button>
            <button className="btn small" onClick={() => openManagement('native')}>管理原生客户端</button>
          </div>
        </Panel>
      )}
      {runtime.map(({ action: current, data, error, isPending }) => {
        const { app, instance } = current
        const auth = accounts.find((item) => item.action.app === app && item.action.instance === instance)
        const login = findAction(actions, 'account.login', app, instance)
        const isRunning = data?.status === 'running' || data?.status === 'unhealthy'
        const buttons = isRunning ? ['restart', 'stop'] : ['start']
        return (
          <section className="panel agent-card" key={actionKey(current)}>
            <div className="flex items-center justify-between gap-4">
              <AgentName app={app} detail={targetName(instance, data?.target)} />
              <Badge status={isPending ? 'pending' : (data?.status ?? 'unknown')} />
            </div>
            {error && <Notice>{error.message}</Notice>}
            <dl className="facts">
              <div>
                <dt>实例 ID</dt>
                <dd>{instance}</dd>
              </div>
              <div>
                <dt>进程 PID</dt>
                <dd>{data?.pid ?? '—'}</dd>
              </div>
              <div>
                <dt>版本</dt>
                <dd>{data?.version || '—'}</dd>
              </div>
              <div>
                <dt>
                  原生账号
                  {auth?.data && ' · ' + (auth.data.source === 'hub' ? 'Hub' : translate(auth.data.source))}
                </dt>
                <dd>
                  {auth ? (
                    <Badge status={auth.data?.status ?? (auth.isPending ? 'pending' : 'unknown')} />
                  ) : (
                    '—'
                  )}
                </dd>
              </div>
            </dl>
            {auth?.error && <Notice>{auth.error.message}</Notice>}
            {auth?.data?.warnings?.map((warning) => (
              <Notice key={warning}>{translate(warning)}</Notice>
            ))}
            {instance === 'default' && <NativeDiagnostics app={app} />}
            <footer>
              {login && (
                <button className="link mr-auto" onClick={() => launch({ action: login })}>
                  <Fingerprint size={15} />
                  登录指引
                </button>
              )}
              {buttons.map((verb) => {
                const action = findAction(actions, 'runtime.' + verb, app, instance)
                const Icon = verb === 'stop' ? Square : verb === 'restart' ? RotateCcw : Power
                return (
                  action && (
                    <button
                      className={'btn ' + (verb === 'start' ? 'primary' : verb === 'stop' ? 'danger' : '')}
                      disabled={isPending || !!error || (!isRunning && data?.status !== 'stopped')}
                      key={verb}
                      onClick={() => launch({ action })}
                    >
                      <Icon size={15} />
                      {action.capability.title}
                    </button>
                  )
                )
              })}
            </footer>
          </section>
        )
      })}
    </div>
  )
}

export function Nodes() {
  const {
    nodes,
    local,
    switchTo,
    openManagement,
    actions,
    snapshot: { node, plugins },
  } = useDashboard()
  const apps = [
    ...new Set(
      actions
        .filter((a) => a.capability.id === 'runtime.status')
        .map((a) => a.app)
        .filter(Boolean),
    ),
  ]
  return (
    <>
      <Panel title={node.name} extra={<Badge status={node.online ? 'online' : 'offline'} />}>
        <dl className="facts node-facts">
          <div>
            <dt>节点标识</dt>
            <dd className="mono">{node.id}</dd>
          </div>
          <div>
            <dt>当前连接</dt>
            <dd>
              {node.id === local.id ? '本机' : '远程'} · {roleName(node.role)}
            </dd>
          </div>
          <div>
            <dt>可查看运行状态</dt>
            <dd>{apps.map(appName).join('、') || '尚未接入'}</dd>
          </div>
          <div>
            <dt>就绪插件</dt>
            <dd>
              {plugins.filter((p) => p.status === 'ready').length} / {plugins.length}
            </dd>
          </div>
        </dl>
        {node.id === local.id && nodes.length === 1 && <LocalService />}
      </Panel>
      <Panel
        title="节点列表"
        label="节点列表"
        extra={
          <span className="muted">
            {nodes.filter((n) => n.online).length} / {nodes.length} 在线
          </span>
        }
      >
        <Table columns={['节点', '角色', '状态', '最近连接', '操作']}>
          {nodes.map((host) => {
            const Icon = host.id === local.id ? Monitor : host.role === 'hub' ? Server : HardDrive
            return (
              <tr key={host.id}>
                <td>
                  <div className="flex items-center gap-3">
                    <Icon size={19} className="text-indigo-500" />
                    <span className="stack">
                      <strong>
                        {host.name}
                        {host.id === local.id && ' · 本机'}
                      </strong>
                      <small>{host.id}</small>
                    </span>
                  </div>
                </td>
                <td>{roleName(host.role)}</td>
                <td>
                  <Badge status={host.online ? 'online' : 'offline'} />
                </td>
                <td>{time(host.last_seen)}</td>
                <td>
                  {host.id === node.id ? (
                    <span className="muted">当前节点</span>
                  ) : (
                    <button
                      className="link"
                      onClick={() => switchTo(host)}
                      disabled={!host.online || (host.id !== local.id && local.role !== 'hub')}
                    >
                      切换
                      <ArrowUpRight size={14} />
                    </button>
                  )}
                </td>
              </tr>
            )
          })}
        </Table>
        <p className="panel-note">
          {!openManagement ? '新节点需通过命令行配对。'
            : local.role === 'standalone' ? '单机角色不参与设备配对。'
            : node.id === local.id
              ? <button className="link mr-2" onClick={() => openManagement('pairing')}>管理配对与委托</button>
              : <button className="link mr-2" onClick={() => switchTo(local)}>返回 {local.name} 管理配对</button>}
          {local.role === 'hub'
            ? '离线节点恢复连接后即可切换。'
            : '如需管理其他设备，请从中心控制台切换节点。'}
        </p>
      </Panel>
      {node.id === local.id && (
        <PairingGuide
          key={local.id}
          local={local}
          paired={nodes.some((n) => n.role === 'hub' && n.id !== local.id)}
        />
      )}
      <Suspense fallback={<Pending />}>
        <ApplicationMatrix />
      </Suspense>
    </>
  )
}

export function AuditLog({ recent = false }: { recent?: boolean }) {
  const query = useAudit()
  const [filter, setFilter] = useState('')
  const { actions } = useDashboard()
  const items = query.data ?? []
  const rows = recent
    ? items.slice(0, 5)
    : items.filter((row) =>
        [
          row.capability,
          row.plugin,
          row.app,
          row.status,
          row.message,
          translate(row.status),
          translate(row.capability),
          translate(row.message),
        ]
          .join(' ')
          .toLowerCase()
          .includes(filter.toLowerCase()),
      )
  return (
    <Panel
      title={recent ? '最近操作' : '操作记录'}
      extra={
        recent ? (
          <a href="#audit" className="jump">
            查看全部
            <ChevronRight />
          </a>
        ) : (
          <label className="filter">
            <Search size={16} />
            <input
              type="search"
              placeholder="搜索操作、插件或状态"
              value={filter}
              aria-label="搜索操作记录"
              onChange={(event) => setFilter(event.target.value)}
            />
          </label>
        )
      }
    >
      <DataState
        query={{ ...query, supported: true }}
        empty={!rows.length ? (filter ? '未找到匹配的操作' : '暂无操作记录') : ''}
      >
        <Table columns={['时间', '操作', '插件', '状态', '详情']}>
          {rows.map((row) => {
            const action = findAction(actions, row.capability, row.app, row.instance || 'default')
            const label = action?.capability.title || translate(row.capability)
            return (
              <tr key={row.id}>
                <td className="mono">{time(row.at)}</td>
                <td>
                  <span className="stack">
                    <strong>{label}</strong>
                    {label !== row.capability && <small>{row.capability}</small>}
                  </span>
                </td>
                <td>{row.plugin || '—'}</td>
                <td>
                  <Badge status={row.status} />
                </td>
                <td className="wrap">{translate(row.message) || '—'}</td>
              </tr>
            )
          })}
        </Table>
      </DataState>
    </Panel>
  )
}
