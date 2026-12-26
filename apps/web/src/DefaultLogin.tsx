import { useEffect, useRef, useState } from 'react'
import { findAction, record, type Action, type Request } from './contracts'
import { useDashboard, type Dashboard } from './dashboard'
import { Badge, Modal, Notice } from './ui'

export function localLogin(
  dashboard: Dashboard,
  app: string,
  id: 'account.login' | 'account.verify_default' = 'account.login',
) {
  const { actions, local, snapshot } = dashboard
  const action = findAction(actions, id, app)
  if (
    !action ||
    !['codex', 'agy'].includes(app) ||
    action.app !== app ||
    action.plugin !== app ||
    action.capability.version !== 1 ||
    action.capability.effect !== 'read' ||
    snapshot.node.id !== local.id ||
    !snapshot.node.online ||
    !snapshot.plugins.some((p) => p.builtin && p.enabled && p.status === 'ready' && p.manifest.id === app)
  )
    return
  if (id === 'account.verify_default')
    return app === 'codex' && action.capability.visibility === 'local' ? action : undefined
  return action.capability.visibility === 'public' ? action : undefined
}

export function DefaultLoginLink() {
  const dashboard = useDashboard()
  const action = localLogin(dashboard, 'codex', 'account.verify_default')
  if (!action) return null
  return (
    <button className="link" type="button" onClick={() => dashboard.launch({ action })}>
      核实默认工作区
    </button>
  )
}

const explanations = {
  verified: '检查时，默认目录和运行中的 Codex 服务使用同一 ChatGPT 工作区，且配置与原生路由相符。',
  auth_expired: '默认客户端未登录或授权已失效。请在本机按官方指引登录，然后重新核实。',
  unverified: '未能确认默认工作区。请核对官方登录、默认目录、配置和该目录的守护进程。',
  unsupported: '仅支持默认 ChatGPT 原生登录。请检查登录类型、供应商、服务地址和配置档案。',
  binding_changed: '核实时发现账号、配置或服务发生变化。请核对当前状态再试。',
  timeout: '本机服务响应超时。请稍后重新核实。',
  rate_limited: '检查受限。请稍后重新核实。',
  unavailable: '本机服务暂不可用。请检查默认目录的 Codex 守护进程。',
  unknown: '未收到与本次核实相符的结果。请刷新插件和本机状态，再重新核实。',
}

// Only the verdict survives the read. Pool digests, paths, and raw errors must
// never reach the generic result view, the query cache or browser storage.
function verdict(data: unknown): keyof typeof explanations {
  if (
    !record(data) ||
    data.app !== 'codex' ||
    data.instance !== 'default' ||
    data.account_id !== undefined ||
    data.source !== 'daemon' ||
    data.mode !== 'native' ||
    !Array.isArray(data.warnings) ||
    data.warnings.length ||
    !record(data.quota)
  )
    return 'unknown'
  const quota = data.quota
  if (
    data.status === 'authenticated' &&
    data.authenticated === true &&
    quota.status === 'ready' &&
    quota.verified_default === true &&
    typeof quota.pool_ref === 'string' &&
    /^native:[0-9a-f]{64}$/.test(quota.pool_ref)
  )
    return 'verified'
  if (quota.pool_ref !== undefined || quota.verified_default !== undefined) return 'unknown'
  if (data.status === 'signed_out' && data.authenticated === false && quota.status === 'auth_expired')
    return 'auth_expired'
  if (data.status !== 'unknown' || data.authenticated !== undefined) return 'unknown'
  switch (quota.status) {
    case 'unverified':
    case 'unsupported':
    case 'binding_changed':
    case 'timeout':
    case 'rate_limited':
    case 'unavailable':
      return quota.status
    default:
      return 'unknown'
  }
}

function Check({ action }: { action: Action }) {
  const dashboard = useDashboard()
  const { api, local, launch } = dashboard
  const [result, setResult] = useState<keyof typeof explanations>()
  const [busy, setBusy] = useState(false)
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [])

  async function inspect() {
    if (pending.current) return
    const request = new AbortController()
    pending.current = request
    setBusy(true)
    setResult(undefined)
    try {
      const reply = await api.invoke(
        local.id,
        action,
        { quota: true, verify_default: true },
        { signal: request.signal, localNode: local.id },
      )
      if (!request.signal.aborted) setResult(reply.status === 'ok' ? verdict(reply.result) : 'unknown')
    } catch {
      if (!request.signal.aborted) setResult('unknown')
    } finally {
      pending.current = null
      if (!request.signal.aborted) setBusy(false)
    }
  }

  const login = localLogin(dashboard, 'codex')
  return (
    <div className="grid gap-3">
      <p>
        仅检查本机默认 Codex 目录、已运行的守护进程和原生路由。不会启动服务、刷新登录、查询配额或调用模型。
      </p>
      <small>本次核实不能确认上游授权仍有效，也不代表任何受管账号。</small>
      <div className="flex flex-wrap items-center gap-3">
        <button className="btn small" type="button" onClick={inspect} disabled={busy}>
          {busy ? '正在核实…' : result ? '再次核实' : '开始核实'}
        </button>
        {result === 'auth_expired' && login && (
          <button className="link" type="button" onClick={() => launch({ action: login, fixed: true })}>
            默认登录指引
          </button>
        )}
      </div>
      {result && (
        <div className="grid gap-2" role="status">
          <Badge status={result === 'verified' || result === 'auth_expired' ? result : 'unverified'} />
          <p>{explanations[result]}</p>
        </div>
      )}
    </div>
  )
}

export function DefaultLoginDialog({ request, onClose }: { request: Request; onClose: () => void }) {
  const dashboard = useDashboard()
  const action = localLogin(dashboard, 'codex', 'account.verify_default')
  const { action: selected, input } = request
  // Never turn a request targeting an account or a desktop into a default check.
  const eligible =
    action &&
    selected.plugin === action.plugin &&
    selected.app === action.app &&
    selected.instance === action.instance &&
    selected.capability.visibility === 'local' &&
    selected.capability.effect === 'read' &&
    selected.capability.version === 1 &&
    (!input || (input.quota === true && input.verify_default === true && Object.keys(input).length === 2))
  return (
    <Modal title="核实默认工作区" detail={dashboard.snapshot.node.name + ' · Codex'} onClose={onClose}>
      <div className="modal-body">
        {eligible ? (
          <Check action={action} key={dashboard.local.id} />
        ) : (
          <Notice>请在目标机器上使用本机默认实例与内置 Codex 插件核实工作区。</Notice>
        )}
      </div>
      <footer>
        <button className="btn primary" type="button" onClick={onClose}>
          关闭窗口
        </button>
      </footer>
    </Modal>
  )
}
