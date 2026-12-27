import { useId, useState } from 'react'
import { ArrowRight } from 'lucide-react'
import { appName } from '../../contracts'
import { Notice, Panel, Pending } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { useAccess } from '../useAccess'
import { explain, validLookup, validResolution, type Lookup, type Point, type Resolution } from './resolution'
import { usePluginData, type Inventory } from './model'
import './dependencies.css'

type Inspect = (point: Point) => void

function Service({ point, root, inspect }: { point: Point; root: Lookup; inspect: Inspect }) {
  const current = point.capability === root.capability && point.version === root.version
  const name = point.capability + ' · v' + point.version
  return <div className="pm-endpoint">
    {current ? <strong>{name}</strong> :
      <button className="btn small" aria-label={'查看 ' + name} onClick={() => inspect(point)}>{name}</button>}
    <small>{point.plugin || '未选定插件'}</small>
  </div>
}

function Relationships({ report, inspect }: { report: Resolution; inspect: Inspect }) {
  const { dependencies, edges, omitted_edges } = report
  return <>
    {!!dependencies?.chain.length && <section className="pm-item" aria-label="阻塞链">
      <strong>阻塞链</strong>
      <ol className="pm-chain">
        {dependencies.chain.map((point, i) => <li key={i}>
          <Service point={point} root={report} inspect={inspect} />
        </li>)}
      </ol>
    </section>}
    <section className="pm-item" aria-label="必需依赖">
      <div className="pm-row">
        <strong>必需依赖</strong>
        <small>消费者使用提供者的能力。选择其他能力可查看它的解析结果。</small>
      </div>
      {!edges.length && !omitted_edges && <p>未发现与此能力相连的必需依赖。</p>}
      {edges.map(({ consumer, provider, reason }, i) =>
        <div className="pm-connection" key={i}>
          <div><small>消费者</small><Service point={consumer} root={report} inspect={inspect} /></div>
          <ArrowRight size={17} aria-hidden="true" />
          <div><small>提供者</small><Service point={provider} root={report} inspect={inspect} /></div>
          {reason && <span>{explain(reason)}</span>}
        </div>)}
      {omitted_edges > 0 && <small>另有 {omitted_edges} 条关系未列出。</small>}
    </section>
  </>
}

function Result({ target, inspect }: { target: Lookup; inspect: Inspect }) {
  const { node } = useControl()
  const { data, error, isFetching } = usePluginData<unknown>('plugins.resolve', target)
  if (isFetching) return <Pending />
  if (error) return <Notice>{managementError(error)}</Notice>
  if (!validResolution(data, node.id, target)) return <Notice>无法核对目标或依赖报告，请刷新管理中心。</Notice>
  const { selected, owner, via, dependencies, candidates } = data
  const blocked = dependencies?.reason || data.error?.code
  return <section className="pm pm-resolution" aria-label="依赖解析结果" aria-live="polite">
    <div className="pm-note">
      <div className="pm-row">
        <strong>{data.capability} · v{data.version}</strong>
        <small>{node.name} · {appName(data.app) || '未指定应用'} / {data.instance} · 登记表第 {data.generation} 代</small>
      </div>
      <div>选中实现　{selected || '无'}{via && ' · ' + explain(via)}{!selected && owner && ' · 指定 ' + owner}</div>
      {blocked ? <div className="pm-blocked">{dependencies?.status === 'waiting' && '等待依赖 · '}{explain(blocked)}</div>
        : dependencies && <div>{explain(dependencies.status)}</div>}
    </div>
    <Relationships report={data} inspect={inspect} />
    <section className="pm-item" aria-label="候选实现">
      <strong>候选实现</strong>
      {!candidates.length && !data.omitted && <p>目标未登记提供此能力的插件。</p>}
      {candidates.map(row => <div key={row.plugin} className="pm-row">
        <span>{row.plugin}{row.version !== null && ' · v' + row.version}</span>
        <small>{explain(row.reason)}</small>
      </div>)}
      {data.omitted > 0 && <small>另有 {data.omitted} 个候选未列出。</small>}
    </section>
  </section>
}

function LookupForm({ data }: { data: Inventory }) {
  const id = useId()
  const [form, setForm] = useState({ capability: '', app: 'codex', instance: 'default', version: '1' })
  const [selection, select] = useState<Lookup>()
  const [revision, refresh] = useState(0)
  const capabilities = [...new Set(data.plugins.flatMap(p => p.capabilities.map(c => c.id)))].sort()
  const apps = [...new Set(data.plugins.flatMap(p => p.apps))].sort()
  function field(key: keyof typeof form) {
    return { value: form[key], onChange: (event: React.ChangeEvent<HTMLInputElement>) => {
      setForm({ ...form, [key]: event.target.value })
      select(undefined)
    } }
  }
  const target = { ...form, version: Number(form.version) }
  const valid = validLookup(target)
  function inspect({ capability, app, instance, version }: Lookup) {
    setForm({ capability, app, instance, version: String(version) })
    select({ capability, app, instance, version })
    refresh(n => n + 1)
  }
  return <Panel title="能力依赖" label="能力依赖">
    <div className="pm-section">
      <p>按当前节点的绑定与权限核对必需依赖，不执行插件。可选依赖在调用时检查。</p>
      <form className="pm" onSubmit={event => { event.preventDefault(); if (valid) inspect(target) }}>
        <div className="pm-grid">
          <label>能力标识<input {...field('capability')} required maxLength={96} list={id + '-cap'}
            placeholder="选择或输入能力标识" autoComplete="off" /></label>
          <datalist id={id + '-cap'}>{capabilities.map(c => <option key={c} value={c} />)}</datalist>
          <label>能力版本<input {...field('version')} required type="number" min={1} max={65535} /></label>
          <label>应用标识<input {...field('app')} maxLength={96} list={id + '-app'} placeholder="留空表示不指定应用" /></label>
          <datalist id={id + '-app'}>{apps.map(app => <option key={app} value={app}>{appName(app)}</option>)}</datalist>
          <label>实例标识<input {...field('instance')} required maxLength={96} /></label>
        </div>
        <div className="pm-row">
          <button type="submit" className="btn primary" disabled={!valid}>查询依赖</button>
          {!!form.capability && !valid && <small>请核对标识和实例。能力版本须为 1 至 65535 的整数。</small>}
        </div>
      </form>
      {selection && <Result key={revision} target={selection} inspect={inspect} />}
    </div>
  </Panel>
}

export function Dependencies({ data }: { data: Inventory }) {
  const { local, node, actions, allowed } = useAccess('')
  if (!actions.some(a => a.id === 'plugins.resolve')) return <Notice>当前目标不支持查询依赖，请先升级目标节点。</Notice>
  if (!allowed('plugins.resolve')) return <Notice>当前目标未委托查看插件依赖。</Notice>
  return <LookupForm key={local.id + '/' + node.id} data={data} />
}
