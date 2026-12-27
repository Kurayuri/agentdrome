import { useState, type FormEvent } from 'react'
import { Fingerprint, KeyRound, Plus } from 'lucide-react'
import type { Provider } from '../../Accounts'
import { useIdentity } from '../../identity/Identity'
import { Empty, Notice, Pending, time, translate } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import {
  checkedProvider, protocols, target, useAccess, useModels, usePresets, useRead, validAddress, validModel,
  type Account, type App, type Directory, type SaveNotice,
} from './data'

type Edit = { credential: true; account?: Account } | { credential: false; provider?: Provider }
interface Props {
  app: App
  data: Directory
  note: SaveNotice
  choose(id: string): void
}

function Endpoint({ app, protocol, endpoint, locked, onProtocol, onEndpoint }: {
  app: App
  protocol: string
  endpoint: string
  locked: boolean
  onProtocol(protocol: string): void
  onEndpoint(value: string): void
}) {
  return <>
    <label className="field min-w-0">上游协议
      <select value={protocol} disabled={locked} onChange={e => onProtocol(e.target.value)}>
        {protocols(app).map(value => <option value={value} key={value}>{translate(value)}</option>)}
      </select>
    </label>
    <label className="field min-w-0 sm:col-span-2">上游地址
      <input type="url" autoComplete="off" maxLength={2048} required placeholder="https://api.example.com/v1"
        disabled={locked} value={endpoint} onChange={e => onEndpoint(e.target.value)} />
      <small>{locked ? '沿用登记密钥时核对的地址。更换目标地址请重新登记账号。'
        : '请输入完整接口地址，不含密钥、查询参数或片段。仅回环地址允许 HTTP。'}</small>
    </label>
  </>
}

function Credential({ app, account, close }: { app: App; account?: Account; close(): void }) {
  const identity = useIdentity()
  const { node, local, preview } = useControl()
  const presets = usePresets(app)
  const [name, setName] = useState(account?.name ?? '')
  const [protocol, setProtocol] = useState(account?.protocol ?? protocols(app)[0])
  const [endpoint, setEndpoint] = useState(account?.base_url ?? '')
  const [error, setError] = useState('')
  const valid = name.trim() && new TextEncoder().encode(name.trim()).length <= 128 && validAddress(endpoint)
  const remote = node.id !== local.id
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!valid || !identity.verified) return
    const field = event.currentTarget.elements.namedItem('credential') as HTMLInputElement
    const secret = field.value
    field.value = ''
    if (!/^[!-~]{1,8192}$/.test(secret) || name.includes(secret) || endpoint.includes(secret)) {
      setError('密钥格式无效，请确认名称与地址中没有密钥，再重新输入。')
      return
    }
    setError('')
    void preview('providers.credential', { app, name: name.trim(), protocol, base_url: endpoint,
      id: account?.id, revision: account?.revision, api_key: secret }, close)
  }
  return (
    <form aria-label="登记目标 API 账号" autoComplete="off"
      className="grid min-w-0 gap-3 rounded-xl border border-slate-200 bg-slate-50 p-4 sm:grid-cols-2" onSubmit={submit}>
      <strong className="sm:col-span-2">{account ? '重新提供' : '登记'} API 密钥 · {node.name}</strong>
      {!account && <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
        {presets.data?.presets.filter(p => p.protocol !== 'native').map(p => <button type="button" key={p.protocol}
          className="btn small" onClick={() => { setProtocol(p.protocol); setEndpoint(p.base_url) }}>套用 {p.name}</button>)}
        <small>模板仅填入协议与地址，不连接服务。</small>
      </div>}
      <label className="field min-w-0">API 账号名称
        <input required maxLength={128} value={name} onChange={e => setName(e.target.value)} />
      </label>
      <Endpoint app={app} protocol={protocol} endpoint={endpoint} locked={remote && !!account}
        onProtocol={setProtocol} onEndpoint={setEndpoint} />
      <div className="grid min-w-0 gap-2 sm:col-span-2">
        {identity.verified ? <>
          <label className="field">API 密钥
            <input type="password" name="credential" autoComplete="new-password" required maxLength={8192} />
          </label>
          <small>{remote ? '输入内容经已配对的中心转交目标节点。' : ''}
            预演提交后立即清空输入。确认后密钥由目标账号库加密保存，页面不能回显。</small>
        </> : <>
          <small>请再次验证管理员身份后输入密钥。取消预演或验证失效后需要重新输入。</small>
          <button type="button" className="btn justify-self-start" disabled={identity.busy} onClick={() => {
            setError('')
            void identity.reauthenticate().catch(() => setError('验证未完成，请重新验证。'))
          }}><Fingerprint size={15} />验证后输入密钥</button>
        </>}
        {error && <Notice>{error}</Notice>}
        <div className="flex flex-wrap justify-end gap-2">
          <button type="button" className="btn" onClick={close}>放弃编辑</button>
          <button className="btn primary" disabled={!valid || !identity.verified}>预览账号登记</button>
        </div>
      </div>
    </form>
  )
}

function ModelChoices({ provider, select }: { provider: Provider; select(id: string): void }) {
  const list = useModels(provider)
  if (list.error) return <small>暂时无法读取模型目录，可手动填写模型。</small>
  if (!list.data) return <Pending />
  return (
    <label className="field min-w-0">从已保存的模型目录选择
      <select defaultValue="" onChange={e => { if (e.target.value) select(e.target.value) }}>
        <option value="">手动填写</option>
        {list.data.models.map(item => <option key={item.model_id} value={item.model_id}>
          {item.alias && item.alias + ' · '}{item.model_id} · {item.source === 'discovered' ? '发现于 ' + time(item.checked_at) : '当前配置'}
        </option>)}
      </select>
      {list.data.has_more && <small>显示前 500 项，其他模型可手动填写。</small>}
    </label>
  )
}

function ProviderEditor({ app, accounts, provider, close }: {
  app: App; accounts: Account[]; provider?: Provider; close(): void
}) {
  const { node, local, preview, allowed } = useAccess(app)
  const [name, setName] = useState(provider?.name ?? '')
  const [model, setModel] = useState(provider?.model ?? '')
  const [id, setId] = useState(provider?.account_id ?? accounts[0]?.id)
  const account = accounts.find(a => a.id === id)
  const [protocol, setProtocol] = useState(provider?.protocol ?? account?.protocol ?? protocols(app)[0])
  const [endpoint, setEndpoint] = useState(provider?.base_url ?? account?.base_url ?? '')
  const valid = account && name.trim() && validAddress(endpoint) && validModel(model)
  return (
    <form aria-label="编辑目标供应商" autoComplete="off"
      className="grid min-w-0 gap-3 rounded-xl border border-slate-200 bg-slate-50 p-4 sm:grid-cols-2"
      onSubmit={event => {
        event.preventDefault()
        if (!valid || !account) return
        void preview('providers.save', { app, id: provider?.id, revision: provider?.revision,
          name: name.trim(), model, protocol, base_url: endpoint, account_id: id, account_revision: account.revision }, close)
      }}>
      <label className="field min-w-0">供应商名称
        <input value={name} required maxLength={128} onChange={e => setName(e.target.value)} />
      </label>
      <label className="field min-w-0">本机 API 账号
        <select value={account?.id ?? ''} onChange={e => {
          const next = accounts.find(a => a.id === e.target.value)
          if (!next) return
          setId(next.id)
          setEndpoint(next.base_url ?? '')
          setProtocol(next.protocol ?? protocols(app)[0])
        }}>
          {!account && <option value="">请选择已核准的账号</option>}
          {accounts.map(a => <option key={a.id} value={a.id}>{a.name} · 修订 {a.revision} · {a.id.slice(0, 8)}</option>)}
        </select>
      </label>
      <Endpoint app={app} protocol={protocol} endpoint={endpoint} locked={node.id !== local.id}
        onProtocol={setProtocol} onEndpoint={setEndpoint} />
      <label className="field min-w-0">完整模型 ID
        <input required maxLength={160} value={model} onChange={e => setModel(e.target.value)} />
        {model && !validModel(model) && <small>请填写客户端支持的完整模型 ID。</small>}
      </label>
      {provider && allowed('providers.models') && <ModelChoices provider={provider} select={setModel} />}
      <div className="flex flex-wrap justify-end gap-2 sm:col-span-2">
        <button type="button" className="btn" onClick={close}>放弃编辑</button>
        <button className="btn primary" disabled={!valid}>预览保存供应商</button>
      </div>
    </form>
  )
}

function Revisions({ app }: { app: App }) {
  const { allowed, preview } = useAccess(app)
  const backups = useRead<{ backups: { at: number; provider: Provider }[] }>('providers.revisions',
    { app }, data => Array.isArray(data?.backups) && data.backups.every(b => checkedProvider(b.provider, app)))
  if (backups.error) return <Notice>{managementError(backups.error)}</Notice>
  if (!backups.data) return <Pending />
  if (!backups.data.backups.length) return <Empty title="暂无供应商历史版本" />
  return <div className="grid min-w-0 gap-2">
    {backups.data.backups.map(({ at, provider: p }) => (
      <div key={p.id + p.revision} className="flex flex-wrap items-center justify-between gap-2">
        <div className="stack">
          <strong>{p.name} · 修订 {p.revision} · {p.model}</strong>
          <small>{time(at)} · {p.base_url}</small>
        </div>
        <button className="btn small" disabled={!allowed('providers.restore')}
          onClick={() => void preview('providers.restore', target(p))}>恢复此版本</button>
      </div>
    ))}
  </div>
}

export function Catalog({ app, data, note, choose }: Props) {
  const { preview, allowed } = useAccess(app)
  const [edit, setEdit] = useState<Edit>()
  const [history, showHistory] = useState(false)
  const accounts = data.accounts.filter(a => a.editable && a.status === 'ready')
  const close = () => setEdit(undefined)
  function network(p: Provider, update: boolean) {
    note('')
    void preview(update ? 'providers.discover' : 'providers.probe', target(p), result =>
      note(update ? p.name + ' · 已更新模型目录，共 ' + result.models + ' 项。' :
        p.name + ' · 连通性检查完成，用时 ' + result.latency_ms + ' 毫秒。'))
  }
  if (edit && allowed(edit.credential ? 'providers.credential' : 'providers.save')) return edit.credential ?
    <Credential app={app} account={edit.account} close={close} /> :
    <ProviderEditor app={app} accounts={accounts} provider={edit.provider} close={close} />
  return <>
    <div className="flex flex-wrap items-center gap-2">
      <button className="btn" disabled={!allowed('providers.credential')} onClick={() => setEdit({ credential: true })}>
        <KeyRound size={15} />添加 API 账号
      </button>
      <button className="btn primary" disabled={!allowed('providers.save') || !accounts.length}
        onClick={() => setEdit({ credential: false })}><Plus size={15} />新增供应商</button>
      <button className="btn" aria-expanded={history} disabled={!allowed('providers.revisions')}
        onClick={() => showHistory(!history)}>{history ? '收起历史版本' : '查看历史版本'}</button>
    </div>
    {history && <Revisions app={app} />}
    {!accounts.length && <small>新增供应商需要先在此目标登记 API 账号。中心仅可将新凭据用于登记时核准的上游地址。</small>}
    {data.accounts.map(a => (
      <div key={a.id} className="flex flex-wrap items-center justify-between gap-2">
        <small>{a.name} · API 账号 · 修订 {a.revision} · {a.status === 'ready' ? '已登记' : '需要重新授权'}</small>
        {a.editable && allowed('providers.credential') &&
          <button className="link" onClick={() => setEdit({ credential: true, account: a })}>重新提供密钥</button>}
      </div>
    ))}
    {!data.providers.length && <Empty title="暂无本机 API 供应商">添加供应商后可选择模型和路由。</Empty>}
    {data.providers.map(p => (
      <article aria-label={p.name} key={p.id} className="grid min-w-0 gap-3 rounded-xl border border-slate-200 p-4">
        <div className="stack">
          <strong>{p.name} · 修订 {p.revision} · {p.model}</strong>
          <small>{translate(p.protocol)} · {p.base_url}</small>
          <small>账号 {data.accounts.find(a => a.id === p.account_id)?.name ?? p.account_id}</small>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button className="btn small primary" onClick={() => choose(p.id)}>选择此供应商</button>
          <button className="btn small" disabled={!allowed('providers.save') || !accounts.length}
            onClick={() => setEdit({ credential: false, provider: p })}>修改供应商与模型</button>
          <button className="btn small" disabled={!allowed('providers.probe')} onClick={() => network(p, false)}>检查连通性</button>
          <button className="btn small" disabled={!allowed('providers.discover')} onClick={() => network(p, true)}>联网刷新模型</button>
          <button className="link danger ml-auto" disabled={!allowed('providers.remove')}
            onClick={() => void preview('providers.remove', target(p))}>移除供应商</button>
        </div>
      </article>
    ))}
  </>
}
