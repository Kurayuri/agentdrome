import { useEffect, useRef, useState } from 'react'
import { GitFork, ShieldCheck } from 'lucide-react'
import { useDashboard } from '../dashboard'
import { Modal } from '../ui'
import { layoutSource, type Layout } from './contract'
import { diagram, ordinal } from './diagram'
import { project, type Graph } from './projection'
import './topology.css'

const LIFETIME = 5 * 60_000

function Diagram({ graph, layout }: { graph: Graph; layout: Layout }) {
  const [focus, setFocus] = useState<number>()
  const viewport = useRef<HTMLDivElement>(null)
  const [available, setAvailable] = useState(690)
  useEffect(() => {
    if (!viewport.current || !window.ResizeObserver) return
    const observer = new ResizeObserver(([entry]) => setAvailable(entry.contentRect.width))
    observer.observe(viewport.current)
    return () => observer.disconnect()
  }, [])
  const { html, height, width } = diagram(graph, layout, focus, available)
  return (
    <>
      <div className="topology-tools">
        <label>
          聚焦设备
          <select value={focus ?? ''} onChange={(e) => setFocus(e.target.value ? Number(e.target.value) : undefined)}>
            <option value="">全部设备</option>
            {graph.devices.map((_, i) => <option key={i} value={i}>设备 {ordinal(i)}</option>)}
          </select>
        </label>
        <div className={'topology-key ' + layout.palette}><span>有效</span><span>七天内到期</span><span>已到期</span></div>
      </div>
      <div ref={viewport} className="topology-viewport" role="region" aria-label="关系图画布" tabIndex={0}>
        <iframe sandbox="" referrerPolicy="no-referrer" title="匿名设备关系图" tabIndex={-1}
          width={width} height={height} srcDoc={html} />
      </div>
      <p className="helper">
        编号只对应本次快照。设备授权按账号分配，关联的供应商共用该授权。连线不保证服务可用。
      </p>
    </>
  )
}

type SessionProps = {
  layout: Layout
  label: string
  graph: Graph
  deadline: number
}

function Session({ layout, label, graph, deadline }: SessionProps) {
  const [stage, setStage] = useState<{ dataExpires: number; grantExpires?: number }>()
  const [online, setOnline] = useState(navigator.onLine)
  const [expired, expire] = useState<number>()
  const close = () => setStage(undefined)
  const expires = Math.min(stage?.grantExpires ?? Infinity, deadline)
  const ready = online && expired !== deadline && deadline > Date.now()
  const shown = ready && stage && stage.dataExpires > Date.now() && expires > Date.now()
  const review = !stage?.grantExpires
  useEffect(() => {
    // Timers may run late after a suspended tab. A new response may extend
    // an uninterrupted session, but cannot bridge an expired snapshot.
    if (stage && stage.dataExpires !== deadline) {
      if (stage.dataExpires <= Date.now()) close()
      else setStage({ ...stage, dataExpires: deadline })
    }
    const visibility = () => {
      if (document.hidden) close()
    }
    const reconnect = () => setOnline(true)
    const disconnect = () => {
      setOnline(false)
      close()
    }
    visibility()
    if (expires <= Date.now()) close()
    // Expire the launcher as well, even while no dialog is mounted.
    const timer = window.setTimeout(() => {
      expire(expires)
      close()
    }, Math.max(0, expires - Date.now()))
    document.addEventListener('visibilitychange', visibility)
    window.addEventListener('pagehide', close)
    window.addEventListener('offline', disconnect)
    window.addEventListener('online', reconnect)
    return () => {
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', visibility)
      window.removeEventListener('pagehide', close)
      window.removeEventListener('offline', disconnect)
      window.removeEventListener('online', reconnect)
    }
  }, [stage, expires, deadline])
  return (
    <>
      <button className="btn small" onClick={() => setStage({ dataExpires: deadline })} disabled={!ready}
        title={!ready ? '等待网络连接、最新授权和设备信息。' : undefined}>
        <GitFork /> 设备关系图
      </button>
      {shown && (
        <Modal title="设备关系图" className={review ? '' : 'topology-modal'}
          detail={'布局插件 · ' + label} onClose={close}>
          <div className="modal-body">
            {review ? (
              <>
                <strong className="flex items-center gap-2">
                  <ShieldCheck size={18} /> 允许在隔离窗口中绘制匿名关系图？
                </strong>
                <p>
                  仅展示本机中心的账号、供应商和设备编号，以及关联、在线与授权期限状态。
                  不展示名称、真实标识、路径、凭据或会话内容。
                </p>
                <p className="helper">
                  布局取自插件清单，数据由控制台绘制，不会传给插件进程。此授权只控制图形展示，不限制已安装程序的系统权限。
                </p>
                <p className="helper">
                  本次查看最多 5 分钟。关闭窗口、切到后台、失去连接、授权或布局变化都会结束查看。
                </p>
              </>
            ) : <Diagram graph={graph} layout={layout} />}
          </div>
          <footer>
            {review ? (
              <>
                <button className="btn" onClick={close}>取消</button>
                <button className="btn primary" onClick={() => {
                  const now = Date.now()
                  if (deadline <= now || document.hidden || !navigator.onLine) return close()
                  setStage({ dataExpires: deadline, grantExpires: now + LIFETIME })
                }}>
                  允许本次查看
                </button>
              </>
            ) : <button className="btn" onClick={close}>撤销查看并关闭</button>}
          </footer>
        </Modal>
      )}
    </>
  )
}

export function TopologyView({ data, updated }: { data: unknown; updated: number }) {
  const dashboard = useDashboard()
  const source = layoutSource(dashboard)
  if (!source || !data) return null
  const model = project(data, dashboard.nodes, updated, dashboard.snapshotUpdatedAt)
  if (!model) return (
    <button disabled className="btn small" title="需有完整的账号、供应商与设备关系，且在关系图的展示上限内。">
      <GitFork /> 设备关系图
    </button>
  )
  return (
    <Session key={JSON.stringify([source.stamp, model.stamp])}
      layout={source.layout} label={source.label} graph={model.graph} deadline={model.deadline} />
  )
}
