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
  // The local desktop adapter exposes only the default CLI and uses the
  // explicit AGY login subcommand. Linux retains its original TUI command.
  const validCommand = localOnly
    ? action.instance === 'default' && accountId === undefined && record(guide) &&
      localLogin(dashboard, action.app)?.plugin === action.plugin && guide.instance === 'default' &&
      guide.command === (action.app === 'agy' ? 'agy login' : 'codex login')
    : record(guide) && loginCommand(guide.command, action.app, accountId)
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
          <dt>在目标节点的终端执行</dt>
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
