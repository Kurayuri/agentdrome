import { useState } from 'react'
import { Notice } from '../../ui'
import { useControl } from '../control'
import { optional, type Program } from './model'

export function Reprice({ target, report }: { target: Program; report(message: string): void }) {
  const { scopes, preview, local, node } = useControl()
  const global = !scopes || scopes.includes('pricing.reprice')
  const grants = scopes?.filter(key => key.startsWith('pricing.reprice:')).map(key => key.split(':')) ?? []
  const [app, choose] = useState(global ? 'codex' : grants[0]?.[1] ?? '')
  const [instance, select] = useState(global ? '' : grants[0]?.[2] ?? '')
  const [offset, skip] = useState(0)
  const [next, advance] = useState<number>()
  const [error, alert] = useState('')
  const valid = global || grants.some(([, a, i]) => a === app && i === instance)
  return <>
    <h2>补齐已有明细的未知金额</h2>
    <p>仅处理此目标账本的一页记录，按时间从新到旧。已计价明细、日汇总和未计量明细跳过，缺少费率的记录仍为未知。每页单独确认。</p>
    <form className="grid gap-3" onChange={() => { report(''); advance(undefined); alert('') }} onSubmit={e => {
      e.preventDefault()
      const form = new FormData(e.currentTarget)
      const read = (name: string) => optional(String(form.get(name) ?? ''))
      const date = (name: string) => {
        const value = read(name)
        return value ? Math.floor(Date.parse(value) / 1000) : undefined
      }
      const from = date('start')
      const to = date('end')
      if (to !== undefined && to <= (from ?? 0)) return alert('结束时间必须晚于起始时间。')
      report('')
      advance(undefined)
      void preview('pricing.reprice', { target, app, instance: optional(instance), app_wide: !instance.trim(),
        model: read('model'), provider: read('provider'), tier: read('tier'), source: read('source'), channel: read('channel'),
        node: read('node'), offset, limit: Number(form.get('limit')), from, to }, result => {
        report(`本页扫描 ${result.scanned} 条 · 补齐 ${result.repriced} 条 · 估算 ${result.estimated_usd} 美元 · 仍未知 ${result.unknown} 条`)
        if (typeof result.next_offset === 'number') advance(result.next_offset)
      })
    }}>
      <div className="grid gap-2 sm:grid-cols-3">
        <label className="field">历史应用<input required maxLength={64} value={app} onChange={e => choose(e.target.value)} /></label>
        <label className="field">实例标识<input maxLength={64} required={!global} value={instance} placeholder="留空含旧版无实例记录"
          onChange={e => select(e.target.value)} /></label>
        <label className="field">计量通道<select name="channel"><option value="sessions">会话与旧账本</option><option value="gateway">网关</option></select></label>
        <label className="field">历史模型<input maxLength={256} name="model" /></label>
        <label className="field">历史供应商<input maxLength={256} name="provider" /></label>
        <label className="field">历史档位<input maxLength={256} name="tier" /></label>
        <label className="field">历史来源<input maxLength={256} name="source" /></label>
        <label className="field">起始时间（含）<input type="datetime-local" name="start" /></label>
        <label className="field">结束时间（不含）<input type="datetime-local" name="end" /></label>
        {node.role === 'hub' && local.id === node.id && <label className="field">账本节点标识<input name="node" defaultValue={node.id} /></label>}
        <label className="field">本页条数<input name="limit" required type="number" min="1" max="20" defaultValue="20" /></label>
        <label className="field">跳过条数<input required type="number" min="0" max="1000000" value={offset} onChange={e => skip(Number(e.target.value))} /></label>
      </div>
      <small>时间按照浏览器本地时区填写。空筛选项涵盖所选应用的全部对应记录。</small>
      {!valid && <Notice>请选择委托范围内的应用和实例。</Notice>}
      {error && <Notice>{error}</Notice>}
      <div><button type="submit" disabled={!valid} className="btn primary">预演历史重计价</button></div>
    </form>
    {next !== undefined && <div><button className="btn" onClick={() => {
      skip(next); advance(undefined); report('')
    }}>转到下一页</button></div>}
  </>
}
