import { useState, type FormEvent } from 'react'
import { useIdentity } from '../../identity/Identity'
import { Notice } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'

interface Catalog {
  accounts: { id: string; name: string }[]
  workspaces: string[]
  definitions: { id: string; name: string; revision: number; account_id: string }[]
}

export function Definitions() {
  const { node, local, allowed, scopes, query, preview, epoch } = useControl()
  const identity = useIdentity()
  const [app, setApp] = useState('codex')
  const [page, setPage] = useState<{ epoch: number; app: string; data: Catalog }>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const remote = local.id !== node.id
  function scope(permission: string) {
    return !remote || scopes?.includes(permission) || scopes?.includes(permission + ':' + app + ':default')
  }
  const readable = allowed('handoff.definitions') && scope('handoff.definitions.read')
  const editable = allowed('handoff.create') && scope('handoff.definitions.write')
  const catalog = identity.verified && readable && page?.epoch === epoch && page.app === app ? page.data : undefined
  async function load() {
    setError('')
    setBusy(true)
    setPage(undefined)
    try {
      if (!identity.verified) await identity.reauthenticate()
      setPage({ epoch, app, data: await query<Catalog>('handoff.definitions', { app }) })
    } catch (failure) {
      setError(managementError(failure))
    } finally {
      setBusy(false)
    }
  }
  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    if (catalog && editable)
      void preview('handoff.create', { app, account_id: form.get('account'), workspace: form.get('workspace'),
        name: String(form.get('name') || '').trim() })
  }

  return (
    <section className="grid min-w-0 gap-3" aria-label="v1 启动定义">
      <strong>管理原有 v1 启动定义</strong>
      <p>这里的定义随受管实例库交接，只有内置适配器和内置账号库接管时才能编辑。保存定义只关联本机原生账号，不证明已经完成官方登录，也不会启动客户端。</p>
      <p>「受管实例」中的运行设置和进程单独管理。此处新建只可选目标已核实的工作目录，使用客户端默认参数。</p>
      {remote && <p>中心仅可使用当前操作者已核实的 Codex 账号，只能移除自己创建的记录。</p>}
      <div className="flex flex-wrap items-end gap-2">
        <label className="field">定义应用
          <select value={app} disabled={busy} onChange={event => {
            setApp(event.target.value)
            setPage(undefined)
            setError('')
          }}>
            <option value="codex">Codex</option>
            <option value="agy">Antigravity</option>
          </select>
        </label>
        <button className="btn" disabled={busy || !readable || identity.busy} onClick={() => void load()}>核对启动定义</button>
      </div>
      {!readable && <Notice>目标未委托查看此应用的 v1 启动定义。</Notice>}
      {error && <Notice>{error} 请核对当前绑定是否为原内置实现。</Notice>}
      {catalog && <>
        {catalog.definitions.map(row => (
          <article key={row.id} className="grid min-w-0 gap-1 rounded-lg border border-slate-200 p-3"
            aria-label={'启动定义 ' + row.name}>
            <strong>{row.name} · 修订 {row.revision}</strong>
            <small>{row.id} · {catalog.accounts.find(a => a.id === row.account_id)?.name || '原有账号'}</small>
            <button className="btn small justify-self-start" disabled={!editable || !allowed('handoff.remove')}
              onClick={() => void preview('handoff.remove', { app, id: row.id, revision: row.revision })}>移除定义</button>
          </article>
        ))}
        {!catalog.definitions.length && <p>尚无 v1 启动定义。</p>}
        {!editable ? <p>当前仅可查看定义。</p> :
          !catalog.accounts.length ? <Notice>请先到「官方登录」登记本机原生账号并核实登录身份。</Notice> :
          !catalog.workspaces.length ? <Notice>请到「受管实例」创建使用默认目录的设置，或由目标本机配置受信工作目录。</Notice> :
          <form className="grid min-w-0 gap-3 sm:grid-cols-2" aria-label="添加 v1 启动定义" onSubmit={save}>
            <label className="field sm:col-span-2">定义名称
              <input name="name" required maxLength={128} autoComplete="off" />
            </label>
            <label className="field">本机原生账号
              <select name="account">{catalog.accounts.map(account =>
                <option key={account.id} value={account.id}>{account.name} · {account.id}</option>)}</select>
            </label>
            <label className="field">受管工作目录
              <select name="workspace">{catalog.workspaces.map(name =>
                <option key={name} value={name}>{name === 'default' ? '默认' : name}</option>)}</select>
            </label>
            <button className="btn primary justify-self-start">预演添加定义</button>
          </form>}
      </>}
    </section>
  )
}
