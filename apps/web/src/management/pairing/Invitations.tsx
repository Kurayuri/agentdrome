import { useEffect, useRef, useState } from 'react'
import { Copy, Eye, EyeOff, Plus } from 'lucide-react'
import { Notice, time } from '../../ui'
import { useControl } from '../control'
import { active, issued, type Invitation, type Issue, type PairingView, type PeerIdentity } from './model'
import { ScopeSummary } from './Scopes'

const stateNames = {
  issued: '等待节点加入', pending: '等待中心核准', approved: '已核准，等待节点回执',
  cancelled: '已取消', expired: '已过期', completed: '配对完成', failed: '连接失败',
}

export function Identity({ peer }: { peer: PeerIdentity }) {
  return (
    <div className="pair-identity">
      <strong><bdi>{peer.name}</bdi></strong>
      <span className="mono">{peer.id}</span>
      <small>证书指纹 · SHA-256</small>
      <code className="mono">{peer.fingerprint}</code>
    </div>
  )
}

export function Invite({ invite, now }: { invite: Invitation; now: number }) {
  const { node, allowed, preview } = useControl()
  const live = active(invite, now)
  const state = !live && ['issued', 'pending', 'approved'].includes(invite.state) ? 'expired' : invite.state
  const approve = live && node.role === 'hub' && state === 'pending' && invite.peer && allowed('pairing.approve')
  return (
    <article className="pair-card" aria-label={'邀请 ' + invite.id.slice(0, 8)}>
      <div className="pair-actions">
        <strong>{stateNames[state]}</strong>
        <small className="mono">{invite.id.slice(0, 8)}</small>
        {live && <small>有效至 {time(invite.expires_at)}</small>}
      </div>
      {invite.peer && (
        <>
          <Identity peer={invite.peer} />
          {!live && <small>申请时选择的权限</small>}
          <ScopeSummary scopes={invite.scopes} />
        </>
      )}
      {approve && <small>请与节点引导页逐项核对名称、证书指纹和委托范围，再确认接入。</small>}
      {node.role === 'node' && state === 'pending' && (
        <small>请在中心核对申请是否送达。如中心未收到，请先取消申请再使用新的邀请码。</small>
      )}
      {state === 'failed' && <Notice>尚未确认配对。请核对中心地址、设备身份和邀请状态，必要时重新邀请。</Notice>}
      {live && (
        <div className="pair-actions">
          {approve && (
            <button className="btn primary" type="button" onClick={() => void preview('pairing.approve', { id: invite.id })}>
              核准配对
            </button>
          )}
          {allowed('pairing.cancel') && (
            <button className="btn danger" type="button" onClick={() => void preview('pairing.cancel', { id: invite.id })}>
              取消邀请
            </button>
          )}
        </div>
      )}
    </article>
  )
}

function Share({ issue, clear }: { issue: Issue; clear: () => void }) {
  const [visible, show] = useState(false)
  const [message, setMessage] = useState('')
  const field = useRef<HTMLInputElement>(null)
  async function copy() {
    try {
      await navigator.clipboard.writeText(issue.code)
      setMessage('已复制。请在新节点的引导页粘贴。')
    } catch {
      show(true)
      setMessage('浏览器未允许写入剪贴板，请手动复制邀请码。')
      requestAnimationFrame(() => field.current?.select())
    }
  }
  return (
    <div className="pair-share">
      <strong>一次性邀请码 · 有效至 {time(issue.expires_at)}</strong>
      <small>请仅交给目标节点。关闭后无法再次查看，如已遗失请取消邀请再创建。</small>
      <div className="pair-actions">
        <input aria-label="一次性邀请码" ref={field} autoComplete="off" type={visible ? 'text' : 'password'}
          readOnly value={issue.code} onFocus={event => event.target.select()} />
        <button type="button" className="icon-btn" aria-label={visible ? '隐藏邀请码' : '显示邀请码'}
          onClick={() => show(!visible)}>{visible ? <EyeOff size={16} /> : <Eye size={16} />}</button>
        <button type="button" className="btn small" onClick={copy}><Copy />复制邀请码</button>
        <button type="button" className="link" onClick={clear}>清除显示</button>
      </div>
      {message && <small role="status">{message}</small>}
    </div>
  )
}

export function HubInvitations({ view, now }: { view: PairingView; now: number }) {
  const { preview, allowed } = useControl()
  // This value is intentionally not in a query key, a URL or persisted
  // browser state. Refetching the invitation list cannot recover the secret.
  const [issue, setIssue] = useState<Issue>()
  const [warning, setWarning] = useState(false)
  const current = view.invitations.find(item => item.id === issue?.id)
  const live = view.invitations.filter(item => active(item, now))
  const history = view.invitations.filter(item => !active(item, now))
  useEffect(() => {
    if (!issue) return
    if (current && current.state !== 'issued') {
      setIssue(undefined)
      return
    }
    // Hide the code locally even when the next readback is slow or offline.
    const expiry = window.setTimeout(() => setIssue(undefined),
      Math.max(0, issue.expires_at * 1000 - Date.now()))
    return () => clearTimeout(expiry)
  }, [issue, current])

  function create() {
    setWarning(false)
    void preview('pairing.invite', {}, result => {
      if (issued(result)) setIssue(result)
      else setWarning(true)
    })
  }

  return (
    <>
      <div className="pair-card">
        <strong>邀请新节点</strong>
        {view.endpoint ? (
          <>
            <span className="mono">{view.endpoint}</span>
            <small>将短期邀请码交给节点管理员。节点选择委托范围并申请加入后，回到这里核对身份。</small>
            {allowed('pairing.invite') && (
              <button type="button" className="btn primary" onClick={create} disabled={!!issue && current?.state === 'issued'}>
                <Plus size={16} />创建邀请
              </button>
            )}
          </>
        ) : <Notice>中心尚未配置可供节点连接的配对地址。请在首次部署时配置节点可达的监听地址。</Notice>}
        {warning && <Notice>未收到可用的邀请码。请先核对下方邀请记录，必要时取消后再创建。</Notice>}
        {issue && issue.expires_at > now && current?.state === 'issued' && (
          <Share key={issue.id} issue={issue} clear={() => setIssue(undefined)} />
        )}
      </div>
      {live.map(item => <Invite key={item.id} invite={item} now={now} />)}
      {!!history.length && (
        <details className="pair-history">
          <summary>历史邀请 · {history.length}</summary>
          {history.map(item => <Invite key={item.id} invite={item} now={now} />)}
        </details>
      )}
    </>
  )
}
