import { useRef, useState } from 'react'
import type { Provider } from '../../Accounts'
import { portable } from '../../ProviderTransfer'
import { record, type Fields } from '../../contracts'
import { Notice, Pending } from '../../ui'
import { managementError } from '../review'
import { useAccess, useModels, type App, type Directory, type SaveNotice } from './data'

interface Props { app: App; data: Directory; note: SaveNotice }

const pin = ({ id, revision }: Provider) => ({ id, revision })

function check(input: unknown, app: App): input is Fields {
  return portable(input) && Array.isArray(input.records) &&
    input.records.every(row => record(row) && row.app === app)
}

function Bundle({ app, data, note }: Props) {
  const { preview, query, allowed } = useAccess(app)
  const [selected, select] = useState<string[]>([])
  const [problem, fail] = useState('')
  const [pending, busy] = useState(false)
  const file = useRef<HTMLInputElement>(null)
  const items = data.providers.filter(p => selected.includes(p.id)).map(pin)
  async function download() {
    busy(true)
    fail('')
    try {
      const result = await query('exchange.export', { app, items })
      if (!check(result, app)) throw new Error()
      const link = document.createElement('a')
      link.href = URL.createObjectURL(new Blob([JSON.stringify(result, null, 2)], { type: 'application/json' }))
      link.download = 'agentdrome-' + app + '-providers.json'
      link.click()
      URL.revokeObjectURL(link.href)
    } catch { fail('无法导出当前修订，请刷新目录后重试。') }
    finally { busy(false) }
  }
  async function inspect() {
    const source = file.current?.files?.[0]
    busy(true)
    fail('')
    try {
      if (!source?.size || source.size > 512 * 1024) throw new Error()
      const bundle: unknown = JSON.parse(await source.text())
      if (source !== file.current?.files?.[0]) return
      if (!check(bundle, app)) throw new Error()
      await preview('exchange.import', { ...bundle, app }, result => {
        note('已迁入 ' + result.inserted + ' 项公开配置，跳过 ' + result.skipped + ' 项。新增账号需要单独授权。')
        if (file.current) file.current.value = ''
      })
    } catch { fail('请选择当前应用的公开清单，至多 100 项、512 KiB，不含账号、密钥或额外字段。') }
    finally { busy(false) }
  }
  return <article aria-label="公开清单" className="grid min-w-0 gap-3 rounded-xl border border-slate-200 p-4">
    <strong>导入与导出公开清单</strong>
    <small>清单仅含名称、应用、协议、模型和上游地址。CC Switch 数据库副本请前往“账号与分配”中的“迁入目录”。</small>
    {data.providers.map(p => <label key={p.id} className="flex flex-wrap items-center gap-2">
      <input type="checkbox" checked={selected.includes(p.id)} onChange={event =>
        select(event.target.checked ? [...selected, p.id] : selected.filter(id => id !== p.id))} />
      {p.name} · 修订 {p.revision} · {p.model}
    </label>)}
    <div><button className="btn small" disabled={!items.length || items.length > 100 || pending || !allowed('exchange.export')}
      onClick={() => void download()}>导出所选配置</button></div>
    {allowed('exchange.import') && <>
      <label className="field">公开供应商清单<input type="file" ref={file} accept=".json" disabled={pending}
        onChange={() => fail('')} /></label>
      <div><button className="btn" disabled={pending} onClick={() => void inspect()}>检查并预演导入</button></div>
    </>}
    {problem && <Notice>{problem}</Notice>}
  </article>
}

function Copy({ app, data, source, note }: Props & { source: Provider }) {
  const { node, local, preview, allowed } = useAccess(app)
  const accounts = data.accounts.filter(a => a.status === 'ready' && a.editable &&
    (node.id === local.id || (source.protocol === a.protocol && source.base_url === a.base_url)))
  const [id, choose] = useState(accounts[0]?.id)
  const [name, edit] = useState('')
  const account = accounts.find(row => row.id === id)
  return <div className="grid min-w-0 gap-3 sm:grid-cols-2">
    <small className="sm:col-span-2">{source.protocol} · {source.base_url} · {source.model}</small>
    <label className="field">复用到本机 API 账号
      <select value={account?.id ?? ''} onChange={e => choose(e.target.value)}>
        <option value="">请选择已核准同一目标的账号</option>
        {accounts.map(a => <option key={a.id} value={a.id}>{a.name} · 修订 {a.revision}</option>)}
      </select>
    </label>
    <label className="field">新供应商名称<input value={name} maxLength={128} onChange={e => edit(e.target.value)} /></label>
    <div><button className="btn" disabled={!name.trim() || !account || !allowed('exchange.copy')}
      onClick={() => account && void preview('exchange.copy', { app, source: pin(source), name: name.trim(),
        account_id: account.id, account_revision: account.revision }, () => {
        note('已复用配置到 ' + name.trim() + '，原供应商保持不变。')
        edit('')
      })}>预演复用配置</button></div>
  </div>
}

function Aliases({ app, source, note }: Omit<Props, 'data'> & { source: Provider }) {
  const { allowed, preview } = useAccess(app)
  const list = useModels(source)
  const [selected, choose] = useState('')
  const [alias, edit] = useState('')
  if (list.error) return <Notice>{managementError(list.error)}</Notice>
  if (!list.data) return <Pending />
  const model = list.data.models.find(m => m.model_id === selected)
  return <div className="grid min-w-0 gap-3 sm:grid-cols-2">
    <label className="field">目录模型
      <select value={model?.model_id ?? ''} onChange={event => {
        const id = event.target.value
        choose(id)
        edit(list.data.models.find(item => item.model_id === id)?.alias ?? '')
      }}>
        <option value="">请选择已保存的模型</option>
        {list.data.models.map(m => <option value={m.model_id} key={m.model_id}>{m.model_id}{m.alias && ' · ' + m.alias}</option>)}
      </select>
    </label>
    <label className="field">模型显示别名<input disabled={!model} maxLength={256} value={alias} placeholder="留空恢复模型 ID"
      onChange={event => edit(event.target.value)} /></label>
    <div><button className="btn" disabled={!allowed('exchange.alias') || !model || (model.alias ?? '') === alias.trim()}
      onClick={() => model && void preview('exchange.alias', { app, source: pin(source), model_id: model.model_id, alias },
        () => note('已更新显示别名，路由仍使用 ' + model.model_id + '。'))}>预演别名变更</button></div>
  </div>
}

export function Exchange(props: Props) {
  const { app, data, note } = props
  const [id, choose] = useState(data.providers[0]?.id)
  const source = data.providers.find(item => item.id === id)
  return <>
    <Bundle {...props} />
    {!!data.providers.length && <article className="grid min-w-0 gap-4 rounded-xl border border-slate-200 p-4">
      <strong>复用配置与模型别名</strong>
      <label className="field">来源供应商
        <select value={source?.id ?? ''} onChange={event => choose(event.target.value)}>
          <option value="">请选择来源</option>
          {data.providers.map(p => <option value={p.id} key={p.id}>{p.name} · 修订 {p.revision}</option>)}
        </select>
      </label>
      {source && <div key={source.id + ':' + source.revision} className="grid min-w-0 gap-4">
        <Copy {...props} source={source} />
        <Aliases app={app} source={source} note={note} />
      </div>}
    </article>}
  </>
}
