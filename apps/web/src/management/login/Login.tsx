import { useEffect, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ExternalLink, Fingerprint, Plus, ShieldCheck } from 'lucide-react'
import { useIdentity } from '../../identity/Identity'
import { Empty, Notice, Panel, Pending, time } from '../../ui'
import { useControl } from '../control'
import { useAccess } from '../useAccess'
import { managementError } from '../review'

type App = 'codex' | 'agy'
type Account = {
  id: string
  name: string
  revision: number
  selected: boolean
  bound: boolean
  observed_at: number | null
}
type Catalog = { accounts: Account[]; attempt_id?: string | null }
type Status = {
  attempt_id: string
  account_id: string
  app: App
  revision: number
  expires_at: number
  state: string
  observation?: string
  user_code?: string
  verification_url?: string
  proof?: { account_fingerprint: string; workspace_fingerprint: string }
}

const loginUrl = 'https://auth.openai.com/codex/device'
const ongoing = ['starting', 'waiting', 'checking', 'external', 'cancelling']
const explanations: Record<string, string> = {
  starting: '正在启动目标客户端…',
  checking: '正在核对目标账号和工作区…',
  cancelling: '正在关闭本次登录…',
  cancelled: '本次等待已取消。已完成的官方登录仍保留在目标端。',
  expired: '本次登录已过期，请重新发起。',
  failed: '官方授权未完成。请核对客户端版本和设备授权设置，再重试。',
  changed: '目标身份、授权或账号资料已变化，请重新核对。',
  unsupported: '当前客户端未提供可用的授权或身份回读接口。请检查版本和设备授权设置。',
  unavailable: '未找到可用的客户端或独立登录目录。请核对目标安装和账号。',
  existing: '此账号已有登录文件。请先回读身份，或登记另一个独立账号。',
  wrong_profile: '客户端未使用所选受管目录，已停止授权。',
  unverified: '账号和工作区证据不完整或不一致，无法绑定。',
  signed_out: '客户端报告当前未登录。',
  shared_keyring: '客户端报告已登录。系统钥匙串可能共享，无法证明当前受管账号的身份，未绑定。',
}

// A device code belongs only to this mounted view. Keep it out of the query
// cache, URLs, browser storage, clipboard automation and operation receipts.
function useProgress(app: App, id?: string | null) {
  const { query, epoch, allowed } = useAccess(app)
  const identity = useIdentity()
  const enabled = allowed('login.status') && identity.verified && !!id
  const [status, setStatus] = useState<Status>()
  const [error, setError] = useState('')
  useEffect(() => {
    setStatus(undefined)
    setError('')
    if (!enabled) return
    const controller = new AbortController()
    const { signal } = controller
    let timer: number | undefined
    async function poll() {
      try {
        const next = await query<Status>('login.status', { app, attempt_id: id }, signal)
        if (signal.aborted) return
        if (next.attempt_id !== id || next.app !== app || !Number.isSafeInteger(next.expires_at)
          || !Number.isSafeInteger(next.revision) || typeof next.state !== 'string') {
          throw new Error('身份回读不完整')
        }
        setStatus(next)
        if (ongoing.includes(next.state)) {
          timer = window.setTimeout(poll, next.state === 'external' ? 2000 : 800)
        }
      } catch (failure) {
        if (!signal.aborted) {
          setStatus(undefined)
          setError(managementError(failure))
        }
      }
    }
    void poll()
    return () => {
      controller.abort()
      window.clearTimeout(timer)
    }
  }, [app, id, enabled, query, epoch])
  return { error, status: enabled && status?.attempt_id === id ? status : undefined }
}

function Progress({ status, account }: { status: Status; account: Account }) {
  const { preview, allowed } = useAccess(status.app)
  const { app, state, proof } = status
  const session = { app, attempt_id: status.attempt_id }
  const challenge = app === 'codex' && state === 'waiting' && status.verification_url === loginUrl
    && /^[A-Z0-9]{4}-[A-Z0-9]{4}$/.test(status.user_code ?? '') && status.expires_at * 1000 > Date.now()
  const external = app === 'agy' && state === 'external'
    && /^[0-9a-fA-F-]{32,36}$/.test(account.id)
  const verified = state === 'verified' && proof
    && [proof.account_fingerprint, proof.workspace_fingerprint].every(value => /^[0-9a-f]{12}$/.test(value))
  return (
    <section className="management-target" aria-label="登录进度">
      <strong>{account.name} · 登录进度</strong>
      {challenge ? (
        <div className="grid gap-2">
          <span>等待设备授权，有效至 {time(status.expires_at, false)}。只在官方页面输入此码。</span>
          <div className="flex flex-wrap items-center gap-4">
            <code className="text-xl tracking-widest font-semibold">{status.user_code}</code>
            <a className="btn" href={loginUrl} target="_blank" rel="noopener noreferrer">
              打开 OpenAI 授权页 <ExternalLink size={14} />
            </a>
          </div>
          <small>请核对官方页面上的账号和工作区。若未启用设备码登录，请先在官方安全设置中开启。</small>
        </div>
      ) : external ? (
        <>
          <span>请在目标机以运行服务的系统用户打开终端，核对数据目录与服务一致。</span>
          <span>使用自定义目录时，请先将 AGENTDROME_HOME 设为该目录，或在 launch 前用 --home 指定该目录。</span>
          <code className="break-all">agentdrome launch agy --account {account.id}</code>
          <span>请在官方交互客户端完成授权。一次性授权信息留在目标机。</span>
          <span>自动查验至 {time(status.expires_at, false)} · {status.observation === 'signed_out'
            ? '客户端报告未登录' : '当前版本未提供可用的登录状态回读'}</span>
        </>
      ) : verified ? (
        <>
          <span>账号与工作区已核实。请核对指纹，确认后才会选择此账号。</span>
          <code>账号指纹 {proof.account_fingerprint} · 工作区指纹 {proof.workspace_fingerprint}</code>
          <div className="mt-2">
            <button className="btn primary" disabled={!allowed('login.bind')}
              onClick={() => void preview('login.bind', session)}><ShieldCheck size={15} />核实并选择账号</button>
          </div>
        </>
      ) : (
        <span>{explanations[state] ?? '登录信息无效或已过期，请重新核对。'}</span>
      )}
      {ongoing.includes(state) && (
        <div className="mt-2">
          <button className="btn small" disabled={!allowed('login.cancel') || state === 'cancelling'}
            onClick={() => void preview('login.cancel', session)}>取消本次登录</button>
        </div>
      )}
    </section>
  )
}

function Accounts({ app }: { app: App }) {
  const { node, local, query, preview, allowed, epoch } = useAccess(app)
  const identity = useIdentity()
  const [name, setName] = useState('')
  const [authError, setAuthError] = useState(false)
  const catalog = useQuery({
    queryKey: ['management', local.id, node.id, 'login.list', app, epoch],
    enabled: allowed('login.list'),
    staleTime: 0, gcTime: 0, retry: false, refetchOnWindowFocus: false,
    queryFn: async ({ signal }) => {
      const data = await query<Catalog>('login.list', { app }, signal)
      if (!Array.isArray(data?.accounts) || !data.accounts.every(item =>
        typeof item.id === 'string' && typeof item.name === 'string' && Number.isSafeInteger(item.revision))) {
        throw new Error('受管账号列表不完整。')
      }
      return data
    },
  })
  const recent = catalog.data?.attempt_id
  const { error, status } = useProgress(app, recent)
  if (!allowed('login.list')) return <Notice>此节点未授予查看受管登录账号的权限。</Notice>
  if (catalog.error) return <Notice>{managementError(catalog.error)}</Notice>
  if (!catalog.data) return <Pending />
  const { accounts } = catalog.data
  const account = accounts.find(item => item.id === status?.account_id && item.revision === status.revision)
  const busy = !!status && ongoing.includes(status.state)
  return (
    <>
      {app === 'agy' && <Notice>Antigravity 使用系统钥匙串，可能影响同机其他实例。请在目标端交互登录，状态回读无法证明独立账号，暂不支持绑定。</Notice>}
      {allowed('login.create') && (
        <form className="flex flex-wrap items-end gap-2" onSubmit={event => {
          event.preventDefault()
          if (name.trim()) void preview('login.create', { app, name: name.trim() }, () => setName(''))
        }}>
          <label className="field grow min-w-0">受管账号名称
            <input placeholder="填写便于识别的名称" value={name} maxLength={128}
              autoComplete="off" onChange={event => setName(event.target.value)} />
          </label>
          <button className="btn" disabled={!name.trim() || new TextEncoder().encode(name.trim()).length > 128}>
            <Plus size={15} />登记账号
          </button>
        </form>
      )}
      {recent && allowed('login.status') && !identity.verified && (
        <div className="flex flex-wrap items-center gap-2">
          <button className="btn" disabled={identity.busy} onClick={() => {
            setAuthError(false)
            void identity.reauthenticate().catch(() => setAuthError(true))
          }}><Fingerprint size={15} />验证后查看登录进度</button>
          {authError && <Notice>身份验证未完成，请重试。</Notice>}
        </div>
      )}
      {error && <Notice>{error}</Notice>}
      {status && (account ? <Progress account={account} status={status} />
        : <Notice>账号已变化，请重新核对。</Notice>)}
      {accounts.length === 0 ? <Empty title="此目标尚无受管账号">先登记账号，随后通过官方客户端授权。</Empty> : (
        <div className="grid gap-3">
          {accounts.map(item => {
            const input = { app, id: item.id, revision: item.revision }
            const retry = status?.account_id === item.id && ['expired', 'cancelled', 'failed'].includes(status.state)
            return (
              <article key={item.id} aria-label={item.name}
                className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 p-4">
                <div className="stack">
                  <strong>{item.name} {item.selected && <span className="text-emerald-700">· 当前选择</span>}</strong>
                  <small>{item.bound && item.observed_at ? '上次核实 ' + time(item.observed_at) : '尚未绑定'} · 修订 {item.revision}</small>
                  <small className="mono">{item.id}</small>
                </div>
                <div className="flex flex-wrap gap-2">
                  <button className="btn small" disabled={busy || !allowed('login.verify')}
                    onClick={() => void preview('login.verify', input)}>回读身份</button>
                  {!item.bound && <button className="btn small primary" disabled={busy || !allowed('login.start')}
                    onClick={() => void preview('login.start', input)}>
                    {retry ? '重新发起登录' : app === 'codex' ? '设备码登录' : '本机登录指引'}
                  </button>}
                  {item.bound && !item.selected && (
                    <button className="btn small primary" disabled={busy || !allowed('login.select')}
                      onClick={() => void preview('login.select', input)}>切换至此账号</button>
                  )}
                </div>
              </article>
            )
          })}
        </div>
      )}
    </>
  )
}

export function Login() {
  const { node } = useControl()
  const [app, setApp] = useState<App>('codex')
  return (
    <Panel title="受管账号" label="受管账号" extra={
      <div className="tabs">
        <button aria-pressed={app === 'codex'} onClick={() => setApp('codex')}>Codex</button>
        <button aria-pressed={app === 'agy'} onClick={() => setApp('agy')}>Antigravity</button>
      </div>
    }>
      <div className="grid gap-4 p-4">
        <p className="helper">凭据保留在 {node.name}。选择账号只影响当前管理员后续创建实例时的默认选择，已有实例保持原样。</p>
        <Accounts key={node.id + app} app={app} />
      </div>
    </Panel>
  )
}
