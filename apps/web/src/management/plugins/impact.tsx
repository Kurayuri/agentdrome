import { appName } from '../../contracts'
import { Notice, number } from '../../ui'
import { kinds, type Change, type Endpoint, type Impact } from './impact-model'
import { explain } from './resolution'
import './impact.css'

const status = { ready: '可用', waiting: '等待依赖', disabled: '已停用', unavailable: '不可用' }
const revisions: Record<string, string> = {
  provider_changed: '所选实现变化', binding_changed: '绑定变化',
  program_changed: '程序或组件版本变化', dependencies_changed: '必需依赖变化',
}

function address(row: Change) {
  if (row.scope === 'global') return '全局'
  const app = row.app ? appName(row.app) || row.app : '未指定应用'
  return row.scope === 'application' ? app + ' · 全部实例' : app + ' / ' + row.instance
}

function Path({ value, label }: { value: Endpoint; label: string }) {
  const { chain, chain_omitted } = value
  return <div className="impact-path">
    <span>{label} · {value.plugin || '未选定实现'} · {status[value.status]}</span>
    {value.reason && <small>{explain(value.reason)}</small>}
    {chain.length > 1 && <ol aria-label={label + '依赖链'}>
      {chain.map((step, i) => <li key={i}>
        {i === 8 && chain_omitted > 0 && <span>省略中间 {number(chain_omitted)} 项</span>}
        <span>{step.capability} · v{step.version} · {step.plugin || '未选定实现'}</span>
      </li>)}
    </ol>}
  </div>
}

function Difference({ row }: { row: Change }) {
  const target = address(row)
  const title = kinds[row.kind] + ' ' + row.capability + ' · ' + target
  return <article className={'impact-row impact-' + row.kind} aria-label={title}>
    <strong>{row.capability} · v{row.version} · {target}</strong>
    <span>{Object.hasOwn(revisions, row.reason) ? revisions[row.reason] : explain(row.reason)}</span>
    <div className="impact-compare">
      <Path label="当前" value={row.before} />
      <Path label="变更后" value={row.after} />
    </div>
  </article>
}

export default function ImpactPreview({ report }: { report: Impact }) {
  const { summary, changes, grants } = report
  const categories = Object.keys(kinds) as Change['kind'][]
  return <section className="impact-preview" aria-label="能力影响预览">
    <h3>能力影响预览</h3>
    <small>按当前声明、绑定和已知目标推算。确认时将重新核对，绑定或授权变化后请重新预演。</small>
    <div className="impact-totals">
      {categories.map(kind => <span key={kind} className={'impact-' + kind}>
        {kinds[kind]} {number(summary[kind])} 项
      </span>)}
      <span>授权变化 {number(summary.authorization)} 个插件</span>
    </div>
    {!report.complete && <Notice>检查已达到上限，影响可能更多。
      {report.omitted > 0 && '有 ' + number(report.omitted) + ' 项已计入汇总，未列出明细。'}
      请先核对影响范围再决定是否继续。
    </Notice>}
    {report.complete && !grants.length && !changes.length && <p>未发现能力或依赖授权变化。</p>}
    {!!grants.length && <section aria-label="依赖授权变化">
      <strong>依赖授权变化</strong>
      {grants.map(row => <div className="impact-row" key={row.plugin}>
        <strong>{row.plugin}</strong>
        {!!row.added.length && <span>核准 {row.added.join('、')}</span>}
        {!!row.removed.length && <span>撤回 {row.removed.join('、')}</span>}
      </div>)}
    </section>}
    {categories.map(kind => {
      const items = changes.filter(row => row.kind === kind)
      return items.length > 0 && <details key={kind} open={changes.length <= 16 || kind === 'pause'}>
        <summary>{kinds[kind]}明细 · {items.length} 项</summary>
        {items.map((row, i) => <Difference key={i} row={row} />)}
      </details>
    })}
    <code>登记表 SHA-256 {report.registry_digest}</code>
  </section>
}
