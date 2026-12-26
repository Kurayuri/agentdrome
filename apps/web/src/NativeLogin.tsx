import { useEffect, useRef, useState } from 'react'
import { findAction, record, type Action } from './contracts'
import { useDashboard } from './dashboard'
import { DefaultLoginLink } from './DefaultLogin'
import { nativeExtension } from './native/actions'
import { loginCommand } from './native/commands'
import { Badge, Notice, translate } from './ui'

type Check = {
  status: string
  login: string
  message: string
}

const outcomes = new Set([
  'authenticated',
  'verified',
  'unverified',
  'login_mismatch',
  'auth_expired',
  'signed_out',
  'binding_changed',
  'binding_missing',
  'unavailable',
])

export function NativeLogin({
  action,
  guide,
  accountId,
}: {
  action: Action
  guide: unknown
  accountId: unknown
}) {
  const {
    actions,
    api,
    local,
    snapshot: { node },
  } = useDashboard()
  const [check, setCheck] = useState<Check>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const request = useRef<AbortController | null>(null)
  useEffect(() => () => request.current?.abort(), [])

  const selected = typeof accountId === 'string' && !!accountId
  const scope = selected ? 'managed_cli' : 'current_login'
  const extension = nativeExtension(action)
  if (
    !record(guide) ||
    guide.status !== 'action_required' ||
    typeof guide.command !== 'string' ||
    !loginCommand(guide.command, action.app, accountId) ||
    (extension && (guide.app !== action.app || guide.scope !== scope)) ||
    guide.account_id !== accountId ||
    (guide.app !== undefined && guide.app !== action.app) ||
    (guide.scope !== undefined && guide.scope !== scope)
  )
    return <Notice>登录指引与所选目标不一致。请刷新账号列表并重新打开。</Notice>

  const verify = findAction(actions, 'account.verify', action.app)
  const version = guide.account_revision
  const localDefault = node.id === local.id && action.instance === 'default'
  const canVerify =
    localDefault &&
    verify?.app === action.app &&
    verify.capability.effect === 'read' &&
    (!extension || (verify.plugin === action.plugin && verify.capability.visibility === 'local')) &&
    (!selected || (typeof version === 'number' && Number.isSafeInteger(version) && version > 0))
  const stale = check && ['binding_changed', 'binding_missing'].includes(check.status)
  const needsLogin = check && ['auth_expired', 'signed_out'].includes(check.status)

  async function confirm() {
    if (!canVerify || !verify || request.current || !node.online || stale) return
    const controller = new AbortController()
    request.current = controller
    setCheck(undefined)
    setBusy(true)
    setError('')
    try {
      const input = selected ? { account_id: accountId, account_revision: version } : {}
      const data = extension
        ? await api.read<unknown>(node.id, verify, input, controller.signal, local.id)
        : await api.read<unknown>(node.id, verify, input, controller.signal)
      if (controller.signal.aborted) return
      if (
        !record(data) ||
        data.app !== action.app ||
        data.instance !== 'default' ||
        data.scope !== scope ||
        data.account_id !== accountId ||
        typeof data.status !== 'string' ||
        !outcomes.has(data.status) ||
        typeof data.login_status !== 'string' ||
        !['authenticated', 'signed_out', 'auth_expired', 'unavailable', 'unknown'].includes(
          data.login_status,
        ) ||
        typeof data.message !== 'string' ||
        data.verified !== (data.status === 'verified') ||
        (data.verified && (!selected || (!extension && action.app !== 'codex') || data.login_status !== 'authenticated')) ||
        (data.status === 'authenticated' && (selected || data.login_status !== 'authenticated')) ||
        (selected &&
          !['binding_changed', 'binding_missing'].includes(data.status) &&
          data.account_revision !== version)
      ) {
        setError('核实结果无法对应本次登录。请刷新账号列表并重新打开指引。')
        return
      }
      setCheck({ status: data.status, login: data.login_status, message: data.message })
    } catch {
      if (!controller.signal.aborted) setError('未收到登录核实结果。请检查本机客户端和插件后重试。')
    } finally {
      if (!controller.signal.aborted) setBusy(false)
      request.current = null
    }
  }

  return (
    <div className="grid gap-3">
      <dl className="result">
        <div>
          <dt>登录范围</dt>
          <dd>{translate(scope)}</dd>
        </div>
        {selected && (
          <div>
            <dt>关联账号</dt>
            <dd>{accountId}</dd>
          </div>
        )}
        <div className="wide">
          <dt>在目标节点的终端执行</dt>
          <dd>
            <code>{guide.command}</code>
          </dd>
        </div>
      </dl>
      {extension ? (
        <p className="helper">仅在本机终端按客户端指引登录。演示时只使用合成身份，请勿输入真实凭据。</p>
      ) : typeof guide.message === 'string' && <p className="helper">{guide.message}</p>}
      {action.instance !== 'default' && <Notice>以上指引用于默认客户端。请在桌面应用内单独核实登录。</Notice>}
      {node.id !== local.id && <p className="helper">请在目标节点本机的控制台或 CLI 核实登录。</p>}
      {canVerify && (
        <>
          <div className="flex flex-wrap items-center gap-3">
            <button
              className="btn small"
              type="button"
              onClick={confirm}
              disabled={busy || !node.online || !!stale}
            >
              {busy
                ? '正在核实…'
                : needsLogin
                  ? '我已重新登录，再次核实'
                  : check
                    ? '再次核实登录'
                    : '我已完成，核实登录'}
            </button>
            <small>仅检查本机状态，不会发起授权或查询配额。</small>
          </div>
          {error && <Notice>{error}</Notice>}
          {check && (
            <div role="status" className="grid gap-2">
              <div className="flex flex-wrap items-center gap-3">
                客户端登录 <Badge status={check.login} />
                {selected && (
                  <>
                    所选账号 <Badge status={check.status} />
                  </>
                )}
                {!selected && check.login !== check.status && <Badge status={check.status} />}
              </div>
              <p>{check.message}</p>
              {!selected && action.app === 'codex' && check.status === 'authenticated' && (
                <DefaultLoginLink />
              )}
            </div>
          )}
        </>
      )}
    </div>
  )
}
