import { useState } from 'react'
import type { Host } from '../../contracts'
import { Notice, Pending, time } from '../../ui'
import { toggle, useAccess, useReport, type App } from './shared'

type Link = { id: string; status: 'active' | 'expiring' | 'expired'; expires_at?: number }
type Account = {
  account_id: string
  name: string
  revision: number
  can_grant: boolean
  providers: { id: string; name: string; protocol: string; model: string }[]
  nodes: Link[]
}
type Topology = { accounts: Account[]; devices: Host[]; at: number; providers_available: boolean }
type Entry = { id: number; at: number; node: string; event: 'grant' | 'renew' | 'revoke'; expires_at?: number }
const status = { active: '生效中', expired: '已过期', expiring: '即将到期' }
const names = { grant: '授予', renew: '调整期限', revoke: '撤回' }

function History({ app, id, devices }: { app: App; id: string; devices: Host[] }) {
  const [before, setBefore] = useState<number>()
  const log = useReport<{ entries: Entry[]; has_more: boolean }>(app, 'assignments.history', { account_id: id, before })
  const entries = log?.data?.entries
  return <section className="grid gap-2" aria-label="节点授权记录">
    <h3>节点授权记录</h3>
    {log?.failed ? <Notice>无法核实历史记录。</Notice> : !entries ? <Pending /> :
      !entries.length ? <small>暂无记录。</small> : entries.map(entry =>
        <small key={entry.id}>{time(entry.at)} · {names[entry.event]} · {devices.find(device => device.id === entry.node)?.name ?? entry.node}
          {entry.expires_at ? ' · 到期 ' + time(entry.expires_at) : ''}</small>)}
    <div className="flex gap-2">
      {before && <button className="btn small" onClick={() => setBefore(undefined)}>最新记录</button>}
      {log?.data?.has_more && <button className="btn small" onClick={() => setBefore(entries?.at(-1)?.id)}>更早记录</button>}
    </div>
  </section>
}

function Create({ app, accounts }: { app: App; accounts: Account[] }) {
  const { allowed, preview } = useAccess(app)
  return <div className="grid gap-3 md:grid-cols-2">
    <form className="panel grid gap-2 p-4" autoComplete="off" onSubmit={event => {
      event.preventDefault()
      const field = event.currentTarget
      const data = new FormData(field)
      field.reset()
      void preview('assignments.credential', { app, name: data.get('name'), api_key: data.get('key') })
    }}>
      <h3>中心托管账号</h3>
      <label className="field">托管账号名称<input name="name" required maxLength={128} /></label>
      <label className="field">托管密钥<input type="password" name="key" required maxLength={8192} autoComplete="new-password" /></label>
      <small>密钥仅保留在中心，节点获得指定账号的使用权。</small>
      <div><button className="btn" disabled={!allowed('assignments.credential')}>登记托管账号</button></div>
    </form>
    <form className="panel grid gap-2 p-4" autoComplete="off" onSubmit={event => {
      event.preventDefault()
      const form = event.currentTarget
      const data = new FormData(form)
      const row = accounts.find(item => item.account_id === data.get('account'))
      if (row) void preview('assignments.provider', {
        app, account_id: row.account_id, account_revision: row.revision,
        name: data.get('name'), model: data.get('model'), base_url: data.get('address'),
      }, () => form.reset())
    }}>
      <h3>中心供应商</h3>
      <label className="field">使用托管账号<select name="account" required defaultValue="">
        <option value="">选择账号</option>
        {accounts.map(a => <option key={a.account_id} value={a.account_id}>{a.name}</option>)}
      </select></label>
      <label className="field">中心供应商名称<input name="name" required maxLength={128} /></label>
      <label className="field">上游地址<input type="url" required name="address" /></label>
      <label className="field">上游模型<input name="model" required maxLength={160} /></label>
      <small>请仅填写你信任的地址。已有授权同时适用于新增供应商。</small>
      <div><button className="btn" disabled={!accounts.length || !allowed('assignments.provider')}>登记中心供应商</button></div>
    </form>
  </div>
}

function Distribution({ app, data }: { app: App; data: Topology }) {
  const { allowed, preview } = useAccess(app)
  const { devices, accounts } = data
  const [ids, setIds] = useState<string[]>([])
  const [nodes, setNodes] = useState<string[]>([])
  const [until, setUntil] = useState('')
  const [history, open] = useState('')
  const peers = [...new Set([...devices.map(d => d.id), ...accounts.flatMap(row => row.nodes.map(n => n.id))])]
  const known = (id: string) => devices.find(row => row.id === id)
  const valid = !!nodes.length && !!ids.length && nodes.length <= 32 && ids.length <= 32
  const expires_at = until ? Math.floor(new Date(until).getTime() / 1000) : undefined
  const grant = valid && data.providers_available && (!until || Number(expires_at) > data.at) &&
    nodes.every(known) && ids.every(id => accounts.find(row => row.account_id === id)?.can_grant)
  function reset() { setIds([]); setNodes([]); setUntil('') }
  return <section className="panel grid gap-3 p-4" aria-label="授权拓扑">
    <h2>授权拓扑</h2>
    {!data.providers_available && <Notice>无法核实全部供应商，暂时只可撤回。</Notice>}
    {!accounts.length && <small>尚未登记中心托管账号。</small>}
    {accounts.map(row => <article className="grid gap-2 border-b pb-3" key={row.account_id} aria-label={row.name}>
      <label className="check-field"><input type="checkbox" checked={ids.includes(row.account_id)}
        onChange={() => setIds(toggle(ids, row.account_id))} />{row.name}</label>
      <small>{row.account_id} · 修订 {row.revision}</small>
      {row.providers.map(p => <div key={p.id}>{p.name} · {p.protocol} · {p.model}</div>)}
      {!row.nodes.length ? <small>未分配节点</small> : row.nodes.map(node =>
        <div key={node.id}>{known(node.id)?.name ?? node.id} · {status[node.status]} · {node.expires_at ? time(node.expires_at) : '长期'}</div>)}
      <div><button className="btn small" aria-expanded={history === row.account_id}
        onClick={() => open(history === row.account_id ? '' : row.account_id)}>授权记录</button></div>
      {history === row.account_id && <History app={app} id={row.account_id} devices={devices} />}
    </article>)}
    <h3>接收节点</h3>
    {peers.map(id => <label className="check-field" key={id}>
      <input type="checkbox" checked={nodes.includes(id)} onChange={() => setNodes(toggle(nodes, id))} />
      {known(id)?.name ?? '已解除配对'} · {id}</label>)}
    {!peers.length && <small>请先在设备配对页添加节点。</small>}
    <label className="field">授权到期时间（本地时间，留空为长期）
      <input type="datetime-local" value={until} onChange={event => setUntil(event.target.value)} /></label>
    <small>已选 {ids.length} 个账号 × {nodes.length} 个节点。授权会覆盖已有期限，并适用于这些账号关联的全部供应商。</small>
    <div className="flex flex-wrap gap-2">
      <button className="btn primary" disabled={!grant || !allowed('assignments.grant')}
        onClick={() => void preview('assignments.grant', { app, ids, nodes, expires_at }, reset)}>预演授予或续期</button>
      <button className="btn" disabled={!valid || !allowed('assignments.revoke')}
        onClick={() => void preview('assignments.revoke', { app, ids, nodes }, reset)}>预演撤回</button>
    </div>
  </section>
}

export function Assignments({ app }: { app: App }) {
  const { allowed } = useAccess(app)
  const topology = useReport<Topology>(app, 'assignments.topology')
  if (!allowed('assignments.topology')) return <Notice>没有读取中心授权的权限。</Notice>
  if (topology?.failed) return <Notice>无法核对中心授权，请检查账号与供应商插件。</Notice>
  if (!topology?.data) return <Pending />
  return <>
    <Create app={app} accounts={topology.data.accounts} />
    <Distribution app={app} data={topology.data} />
  </>
}
