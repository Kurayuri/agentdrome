import { useState, type FormEvent } from 'react'
import { Fingerprint, KeyRound, Plus } from 'lucide-react'
import { useDashboard } from '../dashboard'
import { Modal, Notice, time } from '../ui'
import { useIdentity } from './Identity'
import { AdminSignIn } from './SignIn'

const permissions: Record<string, string> = {
  'management.read': '查看管理状态',
  'management.write': '提交管理操作',
  'management.approve': '核准敏感操作',
  'identity.manage': '管理通行密钥',
}

function Passkeys() {
  const { profile, busy, verified, reauthenticate, add, revoke } = useIdentity()
  const [remove, setRemove] = useState('')
  const [label, setLabel] = useState('')
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  if (!profile) return null
  const selected = profile.devices.find(device => device.id === remove && !device.current)

  async function run(work: () => Promise<unknown>, success: string) {
    setError('')
    setStatus('')
    try {
      await work()
      setStatus(success)
      setRemove('')
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : '请刷新并核对身份。')
    }
  }

  function register(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!verified || busy || !label.trim()) return
    void run(async () => {
      await add(label.trim())
      setLabel('')
    }, '已登记新通行密钥。')
  }

  return (
    <>
      <section className="identity-status">
        <div className="stack">
          <strong>{profile.name} · 管理员</strong>
          <small>登录有效至 {time(profile.expires_at)}</small>
          <small className={verified ? 'success' : ''}>
            {verified ? '再次验证有效至 ' + time(profile.verified_until) : '敏感操作需要再次验证'}
          </small>
        </div>
        <button className="btn small" disabled={busy} onClick={() => void run(reauthenticate, '已再次验证身份。')}>
          <Fingerprint size={15} />再次验证
        </button>
      </section>
      <section className="stack">
        <strong>控制台权限</strong>
        <span className="muted">{profile.permissions.map(id => permissions[id] ?? id).join('、')}</span>
        <small>远程操作还需目标节点单独授权。</small>
      </section>
      {error && <Notice>{error}</Notice>}
      {status && <span role="status" className="success">{status}</span>}
      <section className="identity-keys">
        <strong>已登记的通行密钥</strong>
        {profile.devices.map(device => (
          <div className="identity-key" key={device.id}>
            <KeyRound size={16} />
            <div className="stack">
              <span>{device.label}</span>
              <small>{time(device.created_at)} 登记</small>
            </div>
            {device.current ? <small>当前密钥</small> : (
              <button className="btn small danger" disabled={busy || !verified}
                aria-label={'撤销 ' + device.label} onClick={() => setRemove(device.id)}>撤销</button>
            )}
          </div>
        ))}
        {selected ? (
          <div className="identity-confirm">
            <Notice>撤销「{selected.label}」会同时结束它已登录的管理员会话。需要再次使用时请重新登记。</Notice>
            <div className="flex flex-wrap justify-end gap-2">
              <button className="btn small" disabled={busy} onClick={() => setRemove('')}>取消</button>
              <button className="btn small danger" disabled={busy || !verified}
                onClick={() => void run(() => revoke(selected.id), '已撤销该通行密钥。')}>确认撤销</button>
            </div>
          </div>
        ) : (
          <form className="identity-add" onSubmit={register} method="post">
            <label className="field">
              <span>新通行密钥名称</span>
              <input name="label" required maxLength={64} autoComplete="off" disabled={busy}
                value={label} onChange={event => setLabel(event.target.value)} placeholder="例如，备用安全密钥" />
            </label>
            <button className="btn" disabled={busy || !verified || !label.trim()} type="submit">
              <Plus size={16} />添加密钥
            </button>
          </form>
        )}
        <small>添加或撤销前先再次验证身份。要撤销当前密钥，请先用另一枚密钥登录。</small>
      </section>
    </>
  )
}

export function Account({ close, connect, logout }: {
  close: () => void
  connect: (value: string) => void
  logout: () => void
}) {
  const { admin, busy } = useIdentity()
  const { local } = useDashboard()
  return (
    <Modal title="登录与权限" detail={local.name + ' · 当前控制台'} onClose={close} busy={busy}>
      <div className="modal-body">
        {admin ? <Passkeys /> : (
          <>
            <span className="muted">当前是普通浏览器连接。管理设备和授权前，需使用此控制台的管理员通行密钥。</span>
            <AdminSignIn connect={connect} />
          </>
        )}
      </div>
      {admin && <footer><button className="btn" disabled={busy} onClick={logout}>退出登录</button></footer>}
    </Modal>
  )
}
