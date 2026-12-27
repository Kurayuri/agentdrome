import { useQuery } from '@tanstack/react-query'
import { AlertCircle, CheckCircle2, Network, Server, Settings } from 'lucide-react'
import { Notice, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { labels, phases, units, validStatus, type Intent, type ServiceStatus } from './status'
import './services.css'

function Actions({ status, intents }: { status: ServiceStatus; intents: Intent[] }) {
  const { allowed, preview } = useControl()
  const options = intents.filter(intent => status.available.includes(intent) && allowed('service.' + intent))
  if (!options.length) return null
  return (
    <div className="service-actions">
      {options.map(intent => (
        <button key={intent} className={'btn ' + (
          intent === 'stop' || intent === 'uninstall' ? 'danger' :
            intent === 'start' || intent === 'background' || intent === 'install' ? 'primary' : ''
        )} type="button" onClick={() => void preview('service.' + intent, {})}>
          {labels[intent]}
        </button>
      ))}
    </div>
  )
}

function Receipt({ status }: { status: ServiceStatus }) {
  const { latest } = status
  if (!latest) return null
  const waiting = latest.stage === 'accepted' || latest.stage === 'switching'
  const successful = latest.stage === 'completed'
  return (
    <section className="service-box" aria-label="最近服务操作" role="status">
      <strong>
        {successful ? <CheckCircle2 size={17} /> : <AlertCircle size={17} />}
        {labels[latest.intent]} · {phases[latest.stage]}
      </strong>
      <small>操作 ID · {latest.id}</small>
      <small>管理组件回报于 {time(latest.at)}</small>
      {!successful && <small>{waiting
        ? '管理组件正在交接。连接可能短暂中断，恢复后请核对进程和操作 ID。'
        : '请核对当前进程、管理器状态及操作记录。不会自动重试。'}</small>}
    </section>
  )
}

function Report({ status }: { status: ServiceStatus }) {
  const { unit, manager_pid: manager, process_pid: business } = status
  const { allowed } = useControl()
  return (
    <div className="service-grid">
      <section className="service-box" aria-label="业务进程">
        <strong><Server size={17} />{business ? '业务运行中' : '业务已停止'}</strong>
        <small>Agentdrome {status.version} · 修订 {status.revision}</small>
        {business ? <span>业务 PID {business}</span> : (
          <>
            <span>维护端点 PID {status.maintenance_pid}</span>
            {status.unexpected_exit && <Notice>业务进程于 {time(status.unexpected_exit)} 意外退出。已切换到维护模式，请核对后再启动。</Notice>}
            <small>保留登录和服务管理。业务插件与采集已停止。</small>
          </>
        )}
        <Actions status={status} intents={['start', 'restart', 'stop']} />
        {!!manager && !allowed('service.start') && <small>目标未委托启停权限。</small>}
      </section>
      <section className="service-box" aria-label="独立管理组件">
        <strong><Network size={17} />{manager ? unit.background ? '后台管理' : '前台管理' : '无独立管理组件'}</strong>
        {manager ? (
          <>
            <span>管理 PID {manager}</span>
            <small>启停业务时管理组件保持在线。原会话可能断开，请重新登录并核对状态。</small>
            <Actions status={status} intents={['background']} />
          </>
        ) : <Notice>当前部署未启用独立管理组件。无法从这里启停进程或安装用户服务。</Notice>}
      </section>
      {!!manager && (
        <section className="service-box" aria-label="Linux 用户服务">
          <strong><Settings size={17} />{units[unit.state]}</strong>
          {unit.name && <small className="mono">{unit.name}</small>}
          {unit.state === 'unavailable' && <Notice>无法连接 systemd 用户管理器。仅提供独立管理组件可执行的操作。</Notice>}
          {unit.state === 'conflict' && <Notice>配置、运行进程或单元来源不一致。已停止更改此单元。</Notice>}
          {unit.state === 'legacy' && <small>安装将更新本目录的旧版单元。当前单元未运行且已关闭自启。</small>}
          <small>自启跟随用户管理器。用户级 linger {unit.linger === null ? '状态未知' : unit.linger ? '已开启' : '已关闭'}，
            影响该用户的全部服务，本页面只读。</small>
          {unit.state === 'enabled' && <small>卸载前请先关闭自启。</small>}
          <Actions status={status} intents={['install', 'enable', 'disable', 'uninstall']} />
          {!allowed('service.install') && <small>目标未委托用户服务配置权限。</small>}
        </section>
      )}
      <Receipt status={status} />
    </div>
  )
}

export function Services() {
  const { node, query, allowed, actions } = useControl()
  const enabled = allowed('service.status')
  const status = useQuery({
    queryKey: ['management', node.id, 'service.status'],
    enabled,
    queryFn: async ({ signal }) => {
      const data = await query<unknown>('service.status', {}, signal)
      if (!validStatus(data)) throw new Error('服务状态不完整')
      return data
    },
    gcTime: 0, staleTime: 0, retry: false,
    refetchInterval: ({ state }) => {
      const latest = state.data?.latest
      return state.error || latest?.stage === 'accepted' || latest?.stage === 'switching' ? 2000 : 8000
    },
  })
  if (!enabled) return <Notice>{actions.some(item => item.id === 'service.status')
    ? '目标未委托服务查看权限。' : '请升级目标节点以查看独立管理组件。'}</Notice>
  if (status.error) return <Notice>{managementError(status.error)} 无法核对进程状态，正在重新连接。</Notice>
  if (!status.data) return <Pending />
  return <Report status={status.data} />
}
