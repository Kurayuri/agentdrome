import { findAction, record, type Action } from './contracts'
import { useDashboard } from './dashboard'
import { nativeExtension } from './native/actions'
import { loginCommand } from './native/commands'
import { localLogin, supportsAccount, validRevision } from './native/login'
import { LoginReview } from './native/LoginReview'
import { Notice, translate } from './ui'

export function NativeLogin({
  action,
  guide,
  accountId,
}: {
  action: Action
  guide: unknown
  accountId: unknown
}) {
  const dashboard = useDashboard()
  const { actions, local, snapshot: { node } } = dashboard
  const selected = typeof accountId === 'string' && !!accountId
  const scope = selected ? 'managed_cli' : 'current_login'
  const extension = nativeExtension(action)
  const localOnly = action.capability.visibility === 'local' && !supportsAccount(action)
  // A desktop adapter exposes only the default client. In particular, do
  // not suggest an extra word to AGY that it might interpret as a prompt.
  const validCommand = record(guide) && loginCommand(guide.command, action.app, accountId) &&
    (!localOnly || (action.instance === 'default' && accountId === undefined &&
      localLogin(dashboard, action.app)?.plugin === action.plugin && guide.instance === 'default'))
  if (
    !record(guide) ||
    guide.status !== 'action_required' ||
    typeof guide.command !== 'string' ||
    !validCommand ||
    ((extension || localOnly) && (guide.app !== action.app || guide.scope !== scope)) ||
    (selected && !supportsAccount(action)) ||
    guide.account_id !== accountId ||
    (guide.instance !== undefined && guide.instance !== 'default') ||
    (guide.app !== undefined && guide.app !== action.app) ||
    (guide.scope !== undefined && guide.scope !== scope)
  )
    return <Notice>登录指引与所选目标不一致。请刷新账号列表并重新打开。</Notice>

  if (localOnly && guide.configured === false) {
    return <Notice>{typeof guide.message === 'string' && guide.message.trim()
      ? guide.message
      : '请在节点启动环境中配置本机客户端，重启节点后重新打开登录指引。'}</Notice>
  }

  const verify = findAction(actions, 'account.verify', action.app)
  const version = guide.account_revision
  const canVerify =
    node.id === local.id && action.instance === 'default' &&
    verify?.app === action.app && verify.plugin === action.plugin &&
    verify.capability.effect === 'read' && verify.capability.visibility === 'local' &&
    (!selected || (supportsAccount(verify) && validRevision(version)))
  const account = selected && validRevision(version) ? { id: accountId, revision: version } : undefined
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
          <dt>{localOnly ? '本机登录用法（请使用已配置的程序）' : '在目标节点的终端执行'}</dt>
          <dd><code>{guide.command}</code></dd>
        </div>
      </dl>
      {extension ? (
        <p className="helper">仅在本机终端按客户端指引登录。演示时只使用合成身份，请勿输入真实凭据。</p>
      ) : typeof guide.message === 'string' && <p className="helper">{guide.message}</p>}
      {action.instance !== 'default' && <Notice>以上指引用于默认客户端。请在桌面应用内单独核实登录。</Notice>}
      {node.id !== local.id && <p className="helper">请在目标节点本机的控制台或 CLI 核实登录。</p>}
      {canVerify && verify && (
        <LoginReview key={JSON.stringify([node.id, verify.plugin, action.app, accountId, version])}
          verify={verify} account={account} />
      )}
    </div>
  )
}
