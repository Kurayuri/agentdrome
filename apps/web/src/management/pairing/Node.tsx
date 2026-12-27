import { useRef, useState } from 'react'
import { Notice } from '../../ui'
import { useControl } from '../control'
import { active, currentScopes, sameScopes, type DelegationView, type PairingView } from './model'
import { Invite } from './Invitations'
import { ScopeEditor, ScopeSummary } from './Scopes'

function Join({ permissions }: { permissions: string[] }) {
  const { preview, allowed } = useControl()
  const code = useRef<HTMLInputElement>(null)
  const [ready, setReady] = useState(false)
  const [scopes, setScopes] = useState<string[]>([])

  function join() {
    const value = code.current?.value.trim()
    if (!value) return
    void preview('pairing.join', { code: value, scopes }, () => {
      if (code.current) code.current.value = ''
      setReady(false)
    })
  }

  return (
    <div className="pair-card">
      <strong>接入中心</strong>
      <small>输入中心管理员提供的短期邀请码。在预演中核对中心名称、地址和证书指纹后再提交申请。</small>
      <label className="field">
        中心邀请码
        <input ref={code} type="password" autoComplete="off" spellCheck={false} maxLength={65536}
          onChange={event => setReady(!!event.target.value.trim())} placeholder="粘贴中心提供的一次性邀请码" />
      </label>
      <ScopeEditor permissions={permissions} scopes={scopes} update={setScopes} />
      <button className="btn primary" type="button" disabled={!ready || !allowed('pairing.join')} onClick={join}>
        核对中心身份
      </button>
    </div>
  )
}

function Grant({ view }: { view: DelegationView }) {
  const { allowed, preview } = useControl()
  const current = currentScopes(view)
  const [scopes, setScopes] = useState(current)
  const submit = (next: string[]) => void preview('delegation.set', { revision: view.grant.revision, scopes: next })
  return (
    <div className="pair-card">
      <div className="pair-actions">
        <strong>中心委托</strong>
        <small>修订 {view.grant.revision}</small>
      </div>
      {!!view.grant.destination && view.grant.destination !== view.hub &&
        <Notice>已有委托属于其他中心。新中心需重新选择并确认权限。</Notice>}
      <ScopeSummary scopes={current} />
      {allowed('delegation.set') && (
        <>
          <ScopeEditor permissions={view.permissions} scopes={scopes} update={setScopes} />
          <div className="pair-actions">
            <button type="button" className="btn primary" disabled={sameScopes(current, scopes)}
              onClick={() => submit(scopes)}>预览委托变更</button>
            {!!current.length && (
              <button type="button" className="btn danger" onClick={() => submit([])}>撤回全部委托</button>
            )}
          </div>
          <small>修改后，中心原有管理预演失效。撤回委托会保留配对关系。</small>
        </>
      )}
    </div>
  )
}

export function NodePairing({ view, delegation, now }: {
  view: PairingView
  delegation: DelegationView
  now: number
}) {
  const { joining, peers } = view
  if (peers.length) {
    const [peer] = peers
    if (peers.length !== 1 || delegation.hub !== peer.id + ':' + peer.fingerprint) {
      return <Notice>中心身份发生变化，正在重新核对。当前无法修改委托。</Notice>
    }
    return <Grant key={delegation.hub + '/' + delegation.grant.revision} view={delegation} />
  }
  return (
    <>
      {joining && <Invite invite={joining} now={now} />}
      {!delegation.hub && (!joining || !active(joining, now)) && (
        <Join key={joining?.id} permissions={delegation.permissions} />
      )}
    </>
  )
}
