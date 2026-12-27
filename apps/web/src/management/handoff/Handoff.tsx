import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ArrowRightLeft, CheckCircle2 } from 'lucide-react'
import { Notice, Pending } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Comparison } from './Comparison'
import { Credentials } from './Credentials'
import { Definitions } from './Definitions'
import { keyOf, title, type Candidate, type Receipt, type Store } from './model'
import './handoff.css'

function Program({ caption, value }: { caption: string; value: Candidate }) {
  return <div className="grid min-w-0 content-start gap-1 rounded-lg bg-slate-50 p-3">
    <small>{caption} · {value.builtin ? '随发行版提供' : '已核准的外部程序'}</small>
    <strong>{value.name} · {value.version}</strong>
    <p>{value.id} · {value.enabled ? '启用中' : '已停用'}</p>
    {value.sha256 && <code>SHA-256 {value.sha256}</code>}
    {!!value.missing_required_grants.length && <Notice>缺少交接所需授权 {value.missing_required_grants.join('、')}</Notice>}
  </div>
}

function Wizard({ store, done }: { store: Store; done: (value: Receipt) => void }) {
  const [target, choose] = useState('')
  const candidate = store.choices.find(p => p.id === target)
  if (!store.source || !store.supported) return <Notice>当前实现缺少完整的交接接口，或绑定不可用。请核对插件版本与绑定。</Notice>
  return <>
    <div className="grid min-w-0 gap-3 sm:grid-cols-2">
      <Program caption="当前来源" value={store.source} />
      {candidate ? <Program caption="交接目标" value={candidate} /> :
        <div className="self-center text-slate-600">{store.choices.length
          ? '请选择目标并核对程序来源、版本和授权。' : '请先在「插件与套件」中安装兼容的目标插件并单独核准依赖。保持目标停用。'}</div>}
    </div>
    {!!store.choices.length && <label className="field">目标插件
      <select value={target} onChange={event => choose(event.target.value)}>
        <option value="">请选择目标</option>
        {store.choices.map(choice => <option key={choice.id} value={choice.id}>{choice.name} · {choice.id}</option>)}
      </select>
    </label>}
    {candidate && (candidate.selectable
      ? <Comparison key={candidate.id} store={store} target={candidate.id} done={done} />
      : <Notice>请在「插件与套件」中{candidate.enabled ? '停用目标插件' : '重新启用原内置插件'}后再核对。</Notice>)}
  </>
}

function Transfers() {
  const { allowed, local, node, query, epoch } = useControl()
  const [family, choose] = useState('accounts')
  const [receipt, show] = useState<Receipt>()
  const enabled = allowed('handoff.list')
  const { data, error } = useQuery({
    queryKey: ['management', local.id, node.id, 'handoff.list', epoch],
    queryFn: ({ signal }) => query<{ stores: Store[] }>('handoff.list', {}, signal),
    gcTime: 0, staleTime: 0, retry: false, enabled,
  })
  if (!enabled) return <Notice>请先在目标节点委托查看状态库。</Notice>
  if (error) return <Notice>{managementError(error)}</Notice>
  const store = data?.stores.find(s => keyOf(s) === family)
  if (!store) return <Pending />
  return <>
    <label className="field">交接内容
      <select value={family} onChange={event => choose(event.target.value)}>
        {data?.stores.map(row => <option key={keyOf(row)} value={keyOf(row)}>{title(row)}</option>)}
      </select>
    </label>
    {receipt?.store === family && <article aria-label="交接回读结果" className="grid gap-2 rounded-lg bg-emerald-50 p-3 text-emerald-950">
      <strong className="flex items-center gap-2"><CheckCircle2 size={16} />已回读 {receipt.verified_records} 条记录 · 当前绑定 {receipt.active_owner}</strong>
      <span>{receipt.from} → {receipt.to} · 逐页内容和摘要一致</span>
      <code>计划 SHA-256 {receipt.plan_sha256}</code>
      {receipt.reauthorization_required && <p>API 账号已暂停，请到「账号补录」重新授权。</p>}
      <p>回切时请选择 {receipt.from}，重新核对最新快照后再确认。</p>
    </article>}
    <p>{store.app ? '此应用的 v1 启动定义、默认选择、备份和来源索引整体交接。管理中心的运行设置和已有进程保持原状，客户端文件和密钥不会移动。' :
      '此状态库跨应用共享，按完整能力组切换。'} 任何新写入都会使旧计划失效。</p>
    <Wizard key={family + '/' + epoch} store={store} done={show} />
  </>
}

export function Handoff() {
  const [tab, select] = useState<'transfer' | 'credentials' | 'definitions'>('transfer')
  return <section className="handoff" aria-label="状态交接向导">
    <div className="flex flex-wrap gap-2">
      <button className="btn small" aria-pressed={tab === 'transfer'} onClick={() => select('transfer')}><ArrowRightLeft size={15} />状态切换</button>
      <button className="btn small" aria-pressed={tab === 'credentials'} onClick={() => select('credentials')}>账号补录</button>
      <button className="btn small" aria-pressed={tab === 'definitions'} onClick={() => select('definitions')}>v1 启动定义</button>
    </div>
    {tab === 'credentials' ? <Credentials /> : tab === 'definitions' ? <Definitions /> : <Transfers />}
  </section>
}
