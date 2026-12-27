import { useState, type FormEvent } from 'react'
import { useIdentity } from '../../identity/Identity'
import { Notice } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'

interface Pending {
  owner: string
  version: string
  sha256?: string
  accounts: {
    id: string
    name: string
    revision: number
    custody: 'local' | 'hub'
    assigned_nodes: number
    permitted: boolean
    approved_upstream?: { protocol: string; base_url: string }
  }[]
}

export function Credentials() {
  const { node, local, allowed, scopes, query, preview, epoch } = useControl()
  const identity = useIdentity()
  const [app, setApp] = useState('codex')
  const [list, setList] = useState<{ app: string; epoch: number; pending: Pending }>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const remote = node.id !== local.id
  const permitted = (id: string) => allowed(id) && (!remote || scopes?.includes(id) || scopes?.includes(id + ':' + app + ':default'))
  const pending = list?.epoch === epoch && list.app === app && identity.verified && permitted('handoff.pending')
    ? list.pending : undefined
  async function load() {
    setList(undefined)
    setBusy(true)
    setError('')
    setMessage('')
    try {
      if (!identity.verified) await identity.reauthenticate()
      setList({ epoch, app, pending: await query<Pending>('handoff.pending', { app }) })
    } catch (failure) {
      setError(managementError(failure))
    } finally {
      setBusy(false)
    }
  }
  function submit(event: FormEvent<HTMLFormElement>, account: Pending['accounts'][number]) {
    event.preventDefault()
    if (!pending || !identity.verified || !permitted('handoff.reauthorize')) return
    const input = event.currentTarget.elements.namedItem('credential') as HTMLInputElement
    const secret = input.value
    input.value = ''
    setMessage('')
    if (!/^[!-~]{1,8192}$/.test(secret)) {
      setError('请重新输入有效的 API 密钥。')
      return
    }
    setError('')
    void preview('handoff.reauthorize', {
      app, id: account.id, revision: account.revision, owner: pending.owner, api_key: secret,
    }, result => {
      if (result.status === 'ready' && result.readback_verified)
        setMessage(account.name + ' 已重新授权，已回读修订 ' + String(result.revision) + '。')
    })
  }
  return (
    <section aria-label="交接后重新授权" className="grid min-w-0 gap-3">
      <strong>交接后重新授权</strong>
      <p>这里只列出交接后暂停的 API 账号。新密钥由目标账号库保存，原有节点授权与有效期保留。原生账号仍通过客户端登录。</p>
      {remote && <p>密钥经中心发送至选定节点。中心只能补录自己先前登记且上游仍匹配的账号。其余账号请在目标本机补录。</p>}
      <div className="flex flex-wrap items-end gap-2">
        <label className="field">账号应用
          <select value={app} disabled={busy} onChange={e => {
            setApp(e.target.value)
            setList(undefined)
            setError('')
            setMessage('')
          }}><option value="codex">Codex</option><option value="agy">Antigravity</option></select>
        </label>
        <button className="btn" disabled={!permitted('handoff.pending') || busy || identity.busy} onClick={() => void load()}>
          核对待授权账号
        </button>
      </div>
      {!permitted('handoff.pending') && <Notice>目标未委托查看此应用的待授权账号。</Notice>}
      {error && <Notice>{error} 请检查账号库是否已交接及当前密钥保护方式。</Notice>}
      {message && <p role="status">{message}</p>}
      {pending && <>
        <p>当前账号库 · {pending.owner} · {pending.version}</p>
        {pending.sha256 && <code>SHA-256 {pending.sha256}</code>}
        {!pending.accounts.length && <p>此应用没有待授权的 API 账号。</p>}
        {pending.accounts.map(account => (
          <form key={account.id} aria-label={'重新授权 ' + account.name} autoComplete="off"
            className="grid min-w-0 gap-2 rounded-lg border border-slate-200 p-3" onSubmit={e => submit(e, account)}>
            <strong>{account.name} · 修订 {account.revision}</strong>
            <small>{account.id} · {account.custody === 'local' ? '本机保管' : '中心保管 · ' + account.assigned_nodes + ' 个节点授权'}</small>
            {account.approved_upstream
              ? <p>原核准上游 · {account.approved_upstream.protocol} · {account.approved_upstream.base_url}</p>
              : <p>没有可核实的原上游。请在本机确认引用该账号的全部供应商。</p>}
            {account.permitted && permitted('handoff.reauthorize') ? <>
              <label className="field">新的 API 密钥
                <input name="credential" type="password" autoComplete="new-password" required maxLength={8192} />
              </label>
              <button className="btn justify-self-start">预演重新授权</button>
            </> : <Notice>请到目标本机的状态交接页面补录。</Notice>}
          </form>
        ))}
      </>}
    </section>
  )
}
