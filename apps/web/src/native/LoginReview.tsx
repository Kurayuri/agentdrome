import { useEffect, useRef, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { appName, type Action, type Request } from '../contracts'
import { useDashboard } from '../dashboard'
import { DefaultLoginLink } from '../DefaultLogin'
import { Badge, Modal, Notice, time } from '../ui'
import { identifier } from './commands'
import {
  localLogin, loginVerdict, refreshLogin, supportsAccount, validRevision, type ManagedLogin,
} from './login'

type Target = { verify: Action; account?: ManagedLogin }

// Shared by direct local checks and the final step of a login guide. The
// receipt stays in this component and is discarded on closing or changing scope.
export function LoginReview({ verify, account, direct, onGuide }: Target & {
  direct?: boolean
  onGuide?: () => void
}) {
  const { api, local, snapshot } = useDashboard()
  const client = useQueryClient()
  const [check, setCheck] = useState<ReturnType<typeof loginVerdict>>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const request = useRef<AbortController | null>(null)
  useEffect(() => () => request.current?.abort(), [])

  const needsLogin = check?.status === 'auth_expired' || check?.status === 'signed_out'
  const enabled = local.id === snapshot.node.id && snapshot.node.online && !check?.stale
  const { app } = verify

  async function confirm() {
    if (!enabled || request.current) return
    const controller = new AbortController()
    request.current = controller
    setCheck(undefined)
    setBusy(true)
    setError('')
    try {
      const input = account ? { account_id: account.id, account_revision: account.revision } : {}
      const data = snapshot.supports_expected_plugin
        ? await api.read<unknown>(local.id, verify, input, controller.signal, local.id)
        : await api.read<unknown>(local.id, verify, input, controller.signal)
      if (controller.signal.aborted) return
      const verdict = loginVerdict(data, verify, account)
      if (!verdict) {
        setError('核实结果无法对应本次登录。请刷新账号列表并重新打开指引。')
        return
      }
      setCheck(verdict)
      refreshLogin(client, local.id, app, verdict.stale)
    } catch {
      if (!controller.signal.aborted) setError('未收到登录核实结果。请检查本机客户端和插件后重试。')
    } finally {
      if (!controller.signal.aborted) setBusy(false)
      request.current = null
    }
  }

  const initial = direct ? '开始核实' : '我已完成，核实登录'
  const again = needsLogin ? '我已重新登录，再次核实' : '再次核实登录'
  return (
    <>
      <div className="flex flex-wrap items-center gap-3">
        <button className="btn small" type="button" onClick={confirm} disabled={busy || !enabled}>
          {busy ? '正在核实…' : check ? again : initial}
        </button>
        {needsLogin && onGuide && (
          <button type="button" className="link" onClick={onGuide}>登录指引</button>
        )}
        <small>仅检查本机状态，不会发起授权或查询配额。</small>
      </div>
      {error && <Notice>{error}</Notice>}
      {check && (
        <div role="status" className="grid gap-2">
          <div className="flex flex-wrap items-center gap-3">
            客户端登录 <Badge status={check.login} />
            {account && <>所选账号 <Badge status={check.status} /></>}
            {!account && check.login !== check.status && <Badge status={check.status} />}
          </div>
          <small>本机核实时间 · {time(check.at)}</small>
          <p>{check.message}</p>
          {!direct && !account && app === 'codex' && check.status === 'authenticated' && <DefaultLoginLink />}
        </div>
      )}
    </>
  )
}

type CheckProps = {
  app: string
  account?: ManagedLogin
  failure?: { at?: number }
}

export function LocalCheck({ app, account, failure }: CheckProps) {
  const dashboard = useDashboard()
  const verify = localLogin(dashboard, app, 'account.verify')
  if (!verify || (account && (
    !identifier(account.id) || !validRevision(account.revision) || !supportsAccount(verify)
  ))) return null
  const { snapshot } = dashboard
  const plugin = snapshot.plugins.find((p) => p.manifest.id === verify.plugin)
  if (!plugin) return null
  const title = failure ? '复核本机登录' : account ? '核实受管登录' : '核实本机登录'
  return (
    <button className="link mr-2" type="button" onClick={() => dashboard.launch({
      action: verify, title, fixed: true,
      input: account ? { account_id: account.id, account_revision: account.revision } : {},
      loginReview: { node: snapshot.node.id, version: plugin.manifest.version, failure },
    })}>{title}</button>
  )
}

// The receipt must survive a successful reload of the quota directory. Its
// old "expired" row and button may disappear as soon as the status updates.
export function LoginReviewDialog({ request, onClose }: { request: Request; onClose: () => void }) {
  const dashboard = useDashboard()
  const { action, input, loginReview: context } = request
  const { app } = action
  const verify = localLogin(dashboard, app, 'account.verify')
  const plugin = dashboard.snapshot.plugins.find((p) => p.manifest.id === action.plugin)
  const account = input && identifier(input.account_id) && validRevision(input.account_revision)
    ? { id: input.account_id, revision: input.account_revision }
    : undefined
  const valid = context && context.node === dashboard.local.id && context.version === plugin?.manifest.version &&
    verify && verify.plugin === action.plugin && action.capability.id === 'account.verify' &&
    action.instance === 'default' && request.fixed && input && (account
      ? supportsAccount(verify) && Object.keys(input).length === 2
      : Object.keys(input).length === 0)
  const failure = context?.failure
  const login = localLogin(dashboard, app)
  const guide = login && (!account || supportsAccount(login)) ? () => {
    dashboard.launch({ action: login, fixed: true, input: account ? { account_id: account.id } : undefined })
  } : undefined
  return (
    <Modal title={request.title || '核实本机登录'} detail={dashboard.local.name + ' · ' + appName(app)} onClose={onClose}>
      <div className="modal-body">
        {valid && verify ? (
          <>
            {account ? (
              <div className="stack">
                <strong>受管 CLI 账号 · 修订 {account.revision}</strong>
                <small className="wrap">{account.id}</small>
              </div>
            ) : <strong>默认客户端登录</strong>}
            {failure ? (
              <Notice>
                {failure.at ? time(failure.at) + ' 的额度观测记录了授权过期。' : '打开窗口时，额度目录报告授权过期。'}
                本次核实不会更改历史记录，不能证明上游授权已恢复。
              </Notice>
            ) : <p>结果只代表本次本机检查，无法确认上游授权是否仍然有效。</p>}
            {app === 'agy' && <p className="helper">AGY 可能共享系统钥匙串。请在客户端核对实际账号。</p>}
            <LoginReview verify={verify} account={account} direct onGuide={guide} />
          </>
        ) : <Notice>节点、插件或账号范围已变化。请重新打开本机核实。</Notice>}
      </div>
      <footer>
        <button className="btn primary" type="button" onClick={onClose}>关闭窗口</button>
      </footer>
    </Modal>
  )
}
