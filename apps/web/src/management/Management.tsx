import { Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { CheckCircle2 } from 'lucide-react'
import { ApiError } from '../api'
import { record, type Fields } from '../contracts'
import { useDashboard } from '../dashboard'
import { Modal, Notice, Pending, time } from '../ui'
import { ControlContext, type Action, type Control } from './control'
import { Review, managementError, type Draft } from './review'
import { Navigation, panels, type Panel } from './Navigation'
import './management.css'

interface Discovery {
  actions: Action[]
  host_version: string
  maintenance?: boolean
  observed_at: number
  delegation: { scopes: string[]; revision: number } | null
}
const none: Action[] = []

export function Console({ close, initialPanel = 'collection' }: { close: () => void; initialPanel?: string }) {
  const { api, snapshot: { node }, local } = useDashboard()
  const client = useQueryClient()
  const [panel, setPanel] = useState<Panel>(Object.hasOwn(panels, initialPanel) ? initialPanel as Panel : 'collection')
  const [epoch, update] = useState(0)
  const [draft, setDraft] = useState<Draft>()
  const [status, setStatus] = useState<{ message: string; failure?: boolean } | undefined>(() =>
    Object.hasOwn(panels, initialPanel) ? undefined :
      { message: '当前版本未提供该管理功能，未发送原表单。', failure: true })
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
    maintenance ? key === 'services' || key === 'updates' || key === 'history' : key !== 'pairing' || node.id === local.id)
  const active = available.includes(panel) ? panel : available[0]!
  const View = panels[active][1]
  return (
    <ControlContext.Provider value={context}>
      <Modal title="管理中心" detail={node.name + ' · ' + node.id} onClose={close}
        className="management" busy={locked}>
        <div className="management-workspace">
          <Navigation available={available} active={active} locked={locked} loading={discovery.isFetching}
            refresh={refresh} choose={key => {
              setStatus(undefined)
              setPanel(key)
            }} />
          <div className="modal-body management-body" key={active}>
            {maintenance && <p className="helper">业务服务已停止。可核对用户服务、版本恢复和操作记录。</p>}
            {status && (status.failure ? <Notice>{status.message}</Notice> :
              <div role="status" className="management-ok"><CheckCircle2 size={16} />{status.message}</div>)}
            {discovery.error && (!locked || !discovery.data) ? <Notice>{managementError(discovery.error)}</Notice> :
              !discovery.data ? <Pending /> : <Suspense fallback={<Pending />}><View /></Suspense>}
          </div>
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
