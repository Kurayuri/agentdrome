import { useEffect, useRef, useState, type FormEvent } from 'react'
import { Fingerprint, KeyRound, LockKeyhole, ShieldCheck } from 'lucide-react'
import { ApiError, apiClient } from '../api'
import { Brand, Notice, Pending } from '../ui'
import { identityError, registration, supported, verify } from './protocol'
import './identity.css'

type Connect = { connect: (value: string) => void }
const anonymous = apiClient('', () => {})

function TemporaryLogin({ connect }: Connect) {
  const [error, setError] = useState(false)
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const token = String(new FormData(event.currentTarget).get('token') ?? '').trim()
    if (!token || token.startsWith('admin.')) return setError(true)
    connect(token)
  }
  return (
    <form className="identity-form" method="post" onSubmit={submit}>
      <label className="field">
        <span>访问令牌</span>
        <input name="token" type="password" required autoComplete="off" placeholder="粘贴本机访问令牌" />
      </label>
      {error && <Notice>请使用本机临时令牌。管理员需用通行密钥登录。</Notice>}
      <button className="btn w-full" type="submit"><KeyRound size={16} />连接 Agentdrome</button>
      <small>临时链接和记住的浏览器保留原权限。</small>
    </form>
  )
}

function RegistrationFields() {
  return (
    <>
      <span className="muted">首次使用，请用安装时获取的一次性引导码登记管理员。引导码在服务启动后 15 分钟内有效。</span>
      <label className="field">
        <span>一次性引导码</span>
        <input name="bootstrap" type="password" required autoComplete="off" spellCheck={false}
          placeholder="粘贴安装时获取的引导码" />
      </label>
      <label className="field">
        <span>管理员名称</span>
        <input name="name" required autoComplete="username" maxLength={64} placeholder="例如，张明" />
      </label>
      <label className="field">
        <span>通行密钥名称</span>
        <input name="label" required autoComplete="off" maxLength={64} placeholder="例如，工作笔记本" />
      </label>
    </>
  )
}

function PasskeyForm({ connect }: Connect) {
  const [registered, setRegistered] = useState<boolean>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const pending = useRef<AbortController | null>(null)
  useEffect(() => {
    const request = new AbortController()
    setRegistered(undefined)
    setError('')
    anonymous.identity({ action: 'status' }, request.signal)
      .then(data => { if (!request.signal.aborted) setRegistered(registration(data)) })
      .catch(failure => { if (!request.signal.aborted) setError(identityError(failure)) })
    return () => {
      request.abort()
      pending.current?.abort()
    }
  }, [attempt])

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (pending.current || registered === undefined) return
    const form = new FormData(event.currentTarget)
    const field = (key: string) => String(form.get(key) ?? '').trim()
    const request = new AbortController()
    pending.current = request
    setBusy(true)
    setError('')
    try {
      const command = registered ? { action: 'login' } as const : {
        action: 'register' as const, bootstrap: field('bootstrap'), name: field('name'), label: field('label'),
      }
      const { proof } = await verify(anonymous, command, request.signal)
      if (!request.signal.aborted && proof) connect(proof)
    } catch (failure) {
      if (!request.signal.aborted) {
        setError(!registered && failure instanceof ApiError && failure.code === 'forbidden'
          ? '引导码无效，请使用本次安装服务提供的引导码。'
          : identityError(failure))
      }
    } finally {
      pending.current = null
      setBusy(false)
    }
  }

  if (registered === undefined && !error) return <Pending />
  return (
    <form className="identity-form" method="post" onSubmit={submit}>
      {registered !== undefined && (
        <>
          {registered ? (
            <span className="muted">使用已登记的通行密钥登录。按浏览器提示解锁设备或使用安全密钥。</span>
          ) : <RegistrationFields />}
          <button type="submit" className="btn primary" disabled={busy}>
            {registered ? <Fingerprint size={18} /> : <ShieldCheck size={18} />}
            {busy ? '等待验证…' : registered ? '使用通行密钥登录' : '登记管理员并登录'}
          </button>
        </>
      )}
      {error && (
        <Notice>
          {error}
          <button className="link ml-2" type="button" onClick={() => setAttempt(count => count + 1)}>
            刷新登记状态
          </button>
        </Notice>
      )}
    </form>
  )
}

export function AdminSignIn({ connect }: Connect) {
  // Numeric loopback hosts cannot be used as a WebAuthn RP ID. Build a new
  // URL without carrying over a temporary access link, query or route.
  if (location.protocol === 'http:' && ['127.0.0.1', '[::1]'].includes(location.hostname)) {
    return (
      <a className="btn primary" href={'http://localhost' + (location.port ? ':' + location.port : '') + '/'}
        referrerPolicy="no-referrer">
        <LockKeyhole size={16} />前往本机管理员登录
      </a>
    )
  }
  if (!supported()) {
    return <span className="muted">管理员登录需要支持通行密钥的新版浏览器。请从 localhost 或指定的 HTTPS 地址打开控制台。</span>
  }
  return <PasskeyForm connect={connect} />
}

export function Login({ connect, expired, uncertainLogout }: Connect & { expired: boolean; uncertainLogout: boolean }) {
  return (
    <main className="login">
      <section className="login-form identity-login">
        <Brand />
        <h1>连接控制台</h1>
        {expired && <Notice>令牌无效或登录已过期，请重新连接。</Notice>}
        {uncertainLogout && <Notice>已从当前页面退出。节点未确认注销，请在其他已打开的标签页分别退出。</Notice>}
        <AdminSignIn connect={connect} />
        <details className="identity-legacy" open={!supported() || location.hostname === '127.0.0.1'}>
          <summary>使用临时访问令牌</summary>
          <TemporaryLogin connect={connect} />
        </details>
      </section>
    </main>
  )
}
