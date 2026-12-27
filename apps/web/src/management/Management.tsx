import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { CheckCircle2, RefreshCw } from 'lucide-react'
import { ApiError } from '../api'
import { record, type Fields } from '../contracts'
import { useDashboard } from '../dashboard'
import { Modal, Notice, Pending, time } from '../ui'
import { ControlContext, type Action, type Control } from './control'
import { Review, managementError, type Draft } from './review'
import './management.css'

interface Discovery {
  actions: Action[]
  host_version: string
  maintenance?: boolean
  observed_at: number
  delegation: { scopes: string[]; revision: number } | null
}
const none: Action[] = []
const Collection = lazy(() => import('./Collection').then(({ Collection }) => ({ default: Collection })))
const History = lazy(() => import('./History').then(({ History }) => ({ default: History })))
const Pairing = lazy(() => import('./pairing/Pairing').then(({ Pairing }) => ({ default: Pairing })))
const Login = lazy(() => import('./login/Login').then(({ Login }) => ({ default: Login })))
const Plugins = lazy(() => import('./plugins/Plugins').then(({ Plugins }) => ({ default: Plugins })))
const Instances = lazy(() => import('./instances/Instances').then(({ Instances }) => ({ default: Instances })))
const Providers = lazy(() => import('./providers/Providers').then(({ Providers }) => ({ default: Providers })))
const Services = lazy(() => import('./services/Services').then(({ Services }) => ({ default: Services })))
const Sessions = lazy(() => import('./sessions/Sessions').then(({ Sessions }) => ({ default: Sessions })))
const Handoff = lazy(() => import('./handoff/Handoff').then(({ Handoff }) => ({ default: Handoff })))
const Refresh = lazy(() => import('./refresh/Refresh').then(({ Refresh }) => ({ default: Refresh })))
const Automation = lazy(() => import('./automation/Automation').then(({ Automation }) => ({ default: Automation })))
const panels = {
  collection: ['采集计划', Collection],
  refresh: ['用量与配额', Refresh],
  automation: ['检测与通知', Automation],
  pairing: ['配对与委托', Pairing],
  login: ['官方登录', Login],
  instances: ['受管实例', Instances],
  providers: ['供应商与代理', Providers],
  plugins: ['插件与套件', Plugins],
  sessions: ['会话与迁移', Sessions],
  handoff: ['状态交接', Handoff],
  services: ['用户服务', Services],
  history: ['操作记录', History],
} as const

type Panel = keyof typeof panels

export function Console({ close, initialPanel = 'collection' }: { close: () => void; initialPanel?: Panel }) {
  const { api, snapshot: { node }, local } = useDashboard()
  const client = useQueryClient()
  const [panel, setPanel] = useState<Panel>(initialPanel)
  const [epoch, update] = useState(0)
  const [draft, setDraft] = useState<Draft>()
  const [status, setStatus] = useState<{ message: string; failure?: boolean }>()
  const pending = useRef(false)
  const [preparing, setPreparing] = useState(false)
  const locked = preparing || !!draft
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  const request = useCallback(async <T,>(command: Fields, signal?: AbortSignal) => {
    const response = await api.management<Fields>({ node: node.id, version: 1, command }, signal)
    if (response.node !== node.id || response.version !== 1 || !mounted.current)
      throw new ApiError('目标节点已变化。', 'identity_mismatch')
    return response as T
  }, [api, node.id])
  const discovery = useQuery({
    queryKey: ['management', node.id],
    queryFn: async ({ signal }) => {
      const response = await request<Discovery>({ type: 'discover' }, signal)
      if (!Array.isArray(response.actions) || !response.actions.every(a =>
        a && typeof a.id === 'string' && typeof a.title === 'string' && typeof a.permission === 'string' &&
        a.version === 1 && typeof a.allowed === 'boolean' &&
        ['read', 'change', 'sensitive_read', 'privileged'].includes(a.risk))) {
        throw new ApiError('目标返回了不兼容的操作清单。', 'unsupported')
      }
      return response
    },
    retry: false, staleTime: 0, refetchOnWindowFocus: false, refetchInterval: 30_000,
  })
  const actions = discovery.data?.actions ?? none
  const scopes = discovery.data?.delegation?.scopes
  const allowed = useCallback((id: string) => actions.some(a => a.id === id && a.allowed), [actions])
  const refresh = useCallback(() => {
    update(old => old + 1)
    for (const key of ['management', 'snapshot', 'audit', 'local', 'fleet', 'read']) {
      void client.invalidateQueries({ queryKey: [key] })
    }
  }, [client])
  const query = useCallback(async <T,>(id: string, input: Fields = {}, signal?: AbortSignal) => {
    if (!allowed(id)) throw new ApiError('当前节点未委托此操作。', 'forbidden')
    return (await request<{ result: T }>({ type: 'query', action: id, input }, signal)).result
  }, [allowed, request])
  const preview = useCallback(async (id: string, input: Fields, done?: Draft['done']) => {
    const action = actions.find(a => a.id === id && a.allowed)
    if (!action) {
      setStatus({ message: '此操作需要目标节点单独委托。', failure: true })
      return
    }
    if (pending.current) return
    pending.current = true
    setPreparing(true)
    setStatus({ message: '正在向目标节点请求预演…' })
    try {
      const data = await request<Draft>({ type: 'preview', action: id, input })
      if (data.operation?.node !== node.id || data.operation?.action !== id ||
        data.operation?.state !== 'preview' || !record(data.review) ||
        typeof data.ticket !== 'string' || !Number.isSafeInteger(data.operation.expires_at))
        throw new ApiError('预演无效。', 'identity_mismatch')
      setStatus(undefined)
      setDraft({ action, done, operation: data.operation, review: data.review, ticket: data.ticket })
    } catch (failure) {
      pending.current = false
      setStatus({ message: managementError(failure), failure: true })
    } finally {
      setPreparing(false)
    }
  }, [actions, node.id, request])
  const context = useMemo<Control>(() => ({
    node, local, actions, scopes, epoch, allowed, request, query, preview, refresh,
  }), [node, local, actions, scopes, epoch, allowed, request, query, preview, refresh])
  const maintenance = discovery.data?.maintenance === true
  const available = (Object.keys(panels) as Panel[]).filter(key =>
    maintenance ? key === 'services' || key === 'history' : key !== 'pairing' || node.id === local.id)
  const active = available.includes(panel) ? panel : available[0]!
  const View = panels[active][1]
  return (
    <ControlContext.Provider value={context}>
      <Modal title="管理中心" detail={node.name + ' · ' + node.id} onClose={close}
        className="management" busy={locked}>
        <div className="management-toolbar">
          <div className="tabs" aria-label="管理功能">
            {available.map(key => (
              <button key={key} disabled={locked} aria-pressed={active === key} onClick={() => {
                setStatus(undefined)
                setPanel(key)
              }}>{panels[key][0]}</button>
            ))}
          </div>
          <button className="btn small" onClick={refresh} disabled={locked || discovery.isFetching}>
            <RefreshCw size={14} />重新核对
          </button>
        </div>
        <div className="modal-body management-body">
          {maintenance && <p className="helper">业务服务已停止。仅独立管理组件和操作记录可用。</p>}
          {status && (status.failure ? <Notice>{status.message}</Notice> :
            <div role="status" className="management-ok"><CheckCircle2 size={16} />{status.message}</div>)}
          {discovery.error && (!locked || !discovery.data) ? <Notice>{managementError(discovery.error)}</Notice> :
            !discovery.data ? <Pending /> : <Suspense fallback={<Pending />}><View /></Suspense>}
        </div>
        <div className="management-foot">
          <span>{node.id === local.id ? '本机管理员' : '中心委托'} · {discovery.data?.host_version || '等待节点'}</span>
          {discovery.data && <span>上次核对 {time(discovery.data.observed_at)}</span>}
        </div>
      </Modal>
      {draft && <Review draft={draft} close={(message, failure) => {
        pending.current = false
        setDraft(undefined)
        setStatus(message ? { message, failure } : undefined)
      }} />}
    </ControlContext.Provider>
  )
}
