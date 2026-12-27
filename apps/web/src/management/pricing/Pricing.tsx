import { useEffect, useState, type ReactNode } from 'react'
import { useIdentity } from '../../identity/Identity'
import { Notice, Pending } from '../../ui'
import { Gate } from '../catalog/shared'
import { useControl } from '../control'
import { managementError } from '../review'
import { Compare } from './Compare'
import { Directory } from './Directory'
import { Imports } from './Imports'
import { programs, useReport, type Inventory } from './model'
import { Rates } from './Rates'
import { Reprice } from './Reprice'
import './pricing.css'

const tabs = [
  ['手工费率', 'pricing.rates'], ['试算与比较', 'pricing.quote'], ['目录与规则', 'pricing.catalog'],
  ['导入旧账本', 'pricing.upload'], ['历史重计价', 'pricing.reprice'],
] as const

// A verification timeout unmounts the sensitive form while its reviewed
// operation may still be awaiting confirmation. Keep only the new aggregate
// message on this tab. Never retain a file, filter, price detail or cursor.
function ReceiptGate({ children }: { children(report: (message: string) => void): ReactNode }) {
  const { verified } = useIdentity()
  const [message, report] = useState('')
  useEffect(() => { if (!verified) report('') }, [verified])
  return <Gate>
    {children(report)}
    {message && <p role="status">{message}</p>}
  </Gate>
}

export function Pricing() {
  const { allowed } = useControl()
  const [tab, choose] = useState<string>(allowed('pricing.view') ? 'pricing.rates' : 'pricing.upload')
  const { data, error } = useReport<Inventory>('pricing.view')
  const active = data?.active
  return <section className="managed-pricing grid min-w-0 gap-3" aria-label="价格与重计价">
    <div className="flex flex-wrap gap-2">
      {tabs.map(([label, id]) => <button className="btn small" key={id}
        disabled={!allowed(id)} aria-pressed={tab === id} onClick={() => choose(id)}>{label}</button>)}
    </div>
    <div className="panel grid min-w-0 gap-3 p-4">
      {active && <p>生效计价 · <strong>{programs[active.id]}</strong> · {active.id}</p>}
      {active?.sha256 && <small>已核准外部程序 · SHA-256 {active.sha256}</small>}
      {!allowed(tab) ? <Notice>目标未委托此项操作。请在目标节点核对计价查看和所需变更权限。</Notice> :
        tab === 'pricing.upload' ? <ReceiptGate key={tab}>{report => <Imports report={report} />}</ReceiptGate> :
        !allowed('pricing.view') ? <Notice>请在目标节点委托查看生效费率。</Notice> :
        error ? <Notice>{managementError(error)} 请核对计价实现与绑定。</Notice> :
        !data ? <Pending /> :
        tab === 'pricing.rates' ? <Rates target={data.active} /> :
        tab === 'pricing.quote' ? <Compare {...data} /> :
        tab === 'pricing.catalog' ? <Directory {...data} /> :
        <ReceiptGate key={tab}>{report => <Reprice target={data.active} report={report} />}</ReceiptGate>}
    </div>
  </section>
}
