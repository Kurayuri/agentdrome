import { useState } from 'react'
import { Notice } from '../../ui'
import { useIdentity } from '../../identity/Identity'
import { useControl } from '../control'
import { type Pattern, type Program, type Rules as Settings } from './model'

const labels: Record<string, [string, string, string]> = {
  aliases: ['模型别名', '请求模型', '计价模型'],
  provider_multipliers: ['供应商倍率', '供应商标识', '倍率'],
  tier_multipliers: ['档位倍率', '倍率模型', '倍率'],
  patterns: ['模式匹配', '模型模式', '计价模型'],
}
export function Rules({ target, settings }: { target: Program; settings: Settings }) {
  const { preview, allowed } = useControl()
  const [section, choose] = useState('aliases')
  const [key, setKey] = useState('')
  const [tier, setTier] = useState('')
  const [value, setValue] = useState('')
  const [kind, select] = useState('prefix')
  const patterns = section === 'patterns'
  const tiered = section === 'tier_multipliers'
  const invalid = tiered && (tier.includes('@') || ['default', 'standard', 'auto'].includes(tier.trim()))
  const values = settings[section] ?? (patterns ? [] : {})
  const rows: Pattern[] = Array.isArray(values) ? values :
    Object.entries(values).map(([pattern, model]) => ({ pattern, model, kind: '' }))
  const [name, left, right] = labels[section]
  const write = useIdentity().verified && allowed('pricing.configure')
  const persist = (entries: Pattern[]) => void preview('pricing.configure', { target, section,
    values: patterns ? entries : Object.fromEntries(entries.map(row => [row.pattern, row.model])) })
  return <section className="grid gap-2" aria-label="规则与倍率">
    <h3>规则与倍率</h3>
    <p>每次替换所选规则组。保留其他组，已有档位价优先于档位倍率。</p>
    <label className="field">规则组
      <select value={section} onChange={e => { choose(e.target.value); setKey(''); setTier(''); setValue('') }}>
        {Object.entries(labels).filter(([id]) => id !== 'patterns' || target.id === 'price-rules')
          .map(([id, [label]]) => <option key={id} value={id}>{label}</option>)}
      </select>
    </label>
    {!rows.length ? <small>尚无{name}。</small> : <div className="overflow-auto max-h-80">
      <table aria-label={name}><thead><tr><th>{tiered ? '模型与档位' : left}</th><th>{right}</th><th>操作</th></tr></thead>
        <tbody>{rows.map((entry, i) => <tr key={i}>
          <td>{patterns && (entry.kind === 'prefix' ? '前缀 · ' : '通配 · ')}{entry.pattern}</td>
          <td>{entry.model}</td>
          <td>{write && <button className="btn small" onClick={() => persist(rows.filter((_, j) => j !== i))}>移除规则</button>}</td>
        </tr>)}</tbody>
      </table></div>}
    {invalid && <Notice>仅非默认档位支持倍率，档位中不能包含 @。</Notice>}
    {write && <form className="flex flex-wrap items-end gap-2" onSubmit={e => {
      e.preventDefault()
      if (invalid || !key.trim() || tiered && !tier.trim()) return
      // v1 doubles literal @ characters inside the model before adding the tier.
      const pattern = tiered ? key.trim().replaceAll('@', '@@') + '@' + tier.trim() : key.trim()
      const entry = { kind: patterns ? kind : '', pattern, model: value.trim() }
      const index = rows.findIndex(r => r.kind === entry.kind && r.pattern === entry.pattern)
      persist(index === -1 ? [...rows, entry] : rows.map((r, i) => i === index ? entry : r))
    }}>
      {patterns && <label className="field">匹配方式<select value={kind} onChange={e => select(e.target.value)}>
        <option value="prefix">前缀</option><option value="glob">通配符</option></select></label>}
      <label className="field">{left}<input value={key} maxLength={256} required onChange={e => setKey(e.target.value)} /></label>
      {tiered && <label className="field">倍率档位<input value={tier} maxLength={128} required onChange={e => setTier(e.target.value)} /></label>}
      <label className="field">{right}<input value={value} maxLength={256} required onChange={e => setValue(e.target.value)} /></label>
      <button type="submit" className="btn" disabled={invalid}>预演更新规则</button>
    </form>}
  </section>
}
