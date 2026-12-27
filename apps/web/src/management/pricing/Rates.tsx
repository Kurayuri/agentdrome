import { useState } from 'react'
import { useIdentity } from '../../identity/Identity'
import { Notice, Pending } from '../../ui'
import { Gate } from '../catalog/shared'
import { useControl } from '../control'
import { managementError } from '../review'
import { columns, optional, splitKey, useReport, type Program, type Table } from './model'

export function RateTable({ rates, target, edit }: { rates: Table; target: Program; edit?: (key: string) => void }) {
  const { allowed, preview } = useControl()
  const { verified } = useIdentity()
  const [filter, choose] = useState('')
  const keys = Object.keys(rates)
  if (!keys.length) return <small>尚无手工费率。</small>
  const rows = keys.filter(key => key.includes(filter))
  return <>
    {keys.length > 12 && <label className="field">筛选费率键<input value={filter} onChange={e => choose(e.target.value)} /></label>}
    <div className="overflow-auto max-h-80"><table aria-label="手工费率表">
      <thead><tr><th>模型与档位</th>{columns.map(([id, label]) => <th key={id}>{label}</th>)}<th>管理</th></tr></thead>
      <tbody>{rows.map(key => {
        const { model, tier } = splitKey(key)
        return <tr key={key}>
          <td>{model}{tier && ' · ' + tier}</td>
          {columns.map(([id]) => <td key={id}>{rates[key][id] ?? '未知'}</td>)}
          <td><div className="flex gap-1">
            {edit && allowed('pricing.save') && <button className="btn small" onClick={() => edit(key)}>填入表单</button>}
            {target.id !== 'pricing' && allowed('pricing.unoverride') &&
              <button className="btn small" disabled={!verified} onClick={() => void preview('pricing.unoverride',
                { target, model, tier: optional(tier) })}>取消覆盖</button>}
          </div></td>
        </tr>
      })}</tbody>
    </table></div>
  </>
}

function Sheet({ rates, target }: { rates: Table; target: Program }) {
  const { preview, allowed } = useControl()
  const fresh = { model: '', tier: '', input: '', output: '', cache_read: '', cache_write: '' }
  const [form, set] = useState(fresh)
  const change = (name: keyof typeof form) => ({
    value: form[name], onChange: (e: React.ChangeEvent<HTMLInputElement>) => set({ ...form, [name]: e.target.value }),
  })
  const edit = (key: string) => {
    const row = { ...fresh, ...splitKey(key) }
    for (const [id] of columns) row[id] = rates[key][id] ?? ''
    set(row)
  }
  return <>
    <RateTable rates={rates} target={target} edit={edit} />
    {allowed('pricing.save') && <Gate>
      <form className="grid gap-3" onSubmit={event => {
        event.preventDefault()
        const key = { model: form.model.trim(), tier: optional(form.tier) }
        const rate = { input: form.input, output: form.output, cache_read: optional(form.cache_read), cache_write: optional(form.cache_write) }
        void preview('pricing.save', { target, key, rate }, () => set(fresh))
      }}>
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="field">费率模型<input required maxLength={256} {...change('model')} /></label>
          <label className="field">费率档位<input maxLength={256} placeholder="默认档位留空" {...change('tier')} /></label>
        </div>
        <div className="grid gap-2 sm:grid-cols-4">
          {columns.map(([id, label]) => <label key={id} className="field">{label}单价
            <input inputMode="decimal" pattern="[0-9]+([.][0-9]{1,12})?" placeholder={id.startsWith('cache') ? '留空为未知' : '必填'}
              maxLength={48} required={!id.startsWith('cache')} {...change(id)} />
          </label>)}
        </div>
        <div><button type="submit" className="btn primary">预演保存费率</button></div>
      </form>
    </Gate>}
  </>
}

export function Rates({ target }: { target: Program }) {
  const { data, error } = useReport<{ rates: Table }>('pricing.rates', { target })
  if (error) return <Notice>{managementError(error)}</Notice>
  return <>
    <h2>生效手工费率</h2>
    <p>按每百万 Token 计美元，所有应用共用。未填的缓存单价保留未知，明确填写 0 才表示免费。修改仅影响后续计价。</p>
    {data ? <Sheet rates={data.rates} target={target} /> : <Pending />}
  </>
}
