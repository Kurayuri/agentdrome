import { useState } from 'react'
import type { Fields } from '../../contracts'
import { Notice, Pending } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { columns, optional, programs, sources, useReport, type Inventory, type Quote } from './model'

function Result({ label, data }: { label: string; data: Quote }) {
  const q = data.quote
  return <article className="panel grid min-w-0 content-start gap-2 p-3" aria-label={label}>
    <h3>{label}</h3>
    <strong className="text-lg">{data.cost_usd === null ? '金额未知' : '估算 ' + data.cost_usd + ' 美元'}</strong>
    {q && <>
      <p>计价模型 {q.model} · {q.catalog}{q.rule && ' · ' + q.rule}</p>
      <small>版本 {q.version}</small>
      {q.reason && <Notice>未能完整计价 · {q.reason}</Notice>}
      <p>档位 ×{q.tier_multiplier} {q.tier_source} · 供应商 ×{q.provider_multiplier} {q.multiplier_source}</p>
      <table><thead><tr><th>组成</th><th>每百万单价</th><th>金额</th></tr></thead>
        <tbody>{columns.map(([id, name]) => <tr key={id}>
          <td>{name}</td><td>{q.rates?.[id] ?? '未知'}</td><td>{q.components?.[id] ?? '未知'}</td>
        </tr>)}</tbody>
      </table>
    </>}
  </article>
}

export function Compare({ active, directories }: Inventory) {
  const { allowed } = useControl()
  const [sample, submit] = useState<Fields>()
  const [policy, choose] = useState(directories[0]?.id ?? '')
  const [source, pick] = useState('active')
  const target = directories.find(d => d.id === policy)
  const live = useReport<Quote>('pricing.quote', { ...sample, target: active }, !!sample)
  const second = useReport<Quote>('pricing.compare', { ...sample, target, source }, !!sample && !!target)
  if (!allowed('pricing.quote')) return <Notice>请在目标节点委托试算权限。</Notice>
  return <>
    <h2>同一份用量，核对两种报价</h2>
    <p>填写各自独立的 Token 数。试算离线完成，不写账本，也不向模型发送请求。</p>
    <form className="grid gap-3" onChange={() => submit(undefined)} onSubmit={e => {
      e.preventDefault()
      const fields = new FormData(e.currentTarget)
      submit({ application: String(fields.get('application')), model: String(fields.get('model')).trim(), provider: String(fields.get('provider')).trim(),
        tier: optional(String(fields.get('tier'))), ...Object.fromEntries(columns.map(([key]) => [key, Number(fields.get(key))])) })
    }}>
      <div className="grid gap-2 sm:grid-cols-4">
        <label className="field">试算应用<select name="application">
          <option value="codex">Codex</option><option value="agy">Antigravity</option>
        </select></label>
        <label className="field">试算模型<input required name="model" maxLength={256} /></label>
        <label className="field">试算供应商<input required name="provider" maxLength={256} defaultValue="openai" /></label>
        <label className="field">试算档位<input name="tier" maxLength={256} placeholder="默认" /></label>
      </div>
      <div className="grid gap-2 sm:grid-cols-4">
        {columns.map(([id, name]) => <label key={id} className="field">{name} Token
          <input required type="number" name={id} min="0" max="1000000000000" step="1" defaultValue={id === 'input' ? 1000 : 0} />
        </label>)}
      </div>
      <div className="flex flex-wrap items-end gap-2">
        {!!directories.length && <label className="field">比较实现
          <select value={policy} onChange={e => choose(e.target.value)}>
            <option value="">仅按生效费率</option>
            {directories.map(row => <option key={row.id} value={row.id}>{programs[row.id]}</option>)}
          </select>
        </label>}
        {target && <label className="field">比较版本
          <select value={source} onChange={e => pick(e.target.value)}>
            {Object.entries(sources).map(([id, title]) => <option key={id} value={id}>{title}</option>)}
          </select>
        </label>}
        <button className="btn primary" type="submit">核对报价</button>
      </div>
    </form>
    {sample && <div className="grid min-w-0 gap-3 md:grid-cols-2">
      {live.error ? <Notice>{managementError(live.error)}</Notice> :
        live.data ? <Result label="生效报价" data={live.data} /> : <Pending />}
      {target && (second.error ? <Notice>比较目录不可用，请核对版本和实现授权。</Notice> :
        second.data ? <Result label="比较报价" data={second.data} /> : <Pending />)}
    </div>}
  </>
}
