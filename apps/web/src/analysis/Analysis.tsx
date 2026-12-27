import { useState } from 'react'
import { findAction } from '../contracts'
import { useDisplay } from './display'
import { useDashboard } from '../dashboard'
import { channels, gatewayReader } from '../ledger/usage'
import { Empty, Notice } from '../ui'
import { lastMonth, type Scope } from './dates'
import { Filters } from './Scope'
import { reviewed, views } from './views'
import { Extension } from './View'
import { UsageReport } from './UsageReport'
import { QuotaReport } from './QuotaReport'
import { available } from './simulation/comparison'
import { Simulation } from './simulation/Simulation'
import './analysis.css'

export default function Analysis({ initial = 'usage' }: { initial?: string }) {
  const ctx = useDashboard()
  const simulation = available(ctx, 'codex') || available(ctx, 'agy')
  const {
    actions,
    snapshot: { node },
  } = ctx
  const options = views(actions)
  const prefs = useDisplay(node.id)
  const supportsRules = !!findAction(actions, 'analysis.usage')?.capability.input_schema.properties?.display
  const [selected, select] = useState(initial)
  const [usage, changeUsage] = useState<Scope>(() => ({ ...lastMonth() }))
  const [quota, changeQuota] = useState<Scope>(() => ({ ...lastMonth() }))
  const extension = options.find((v) => v.key === selected)
  const simulate = !!simulation && selected === 'simulation'
  const id =
    simulate || extension || ['usage', 'performance', 'quota'].includes(selected) ? selected : 'usage'
  const name = simulate
    ? undefined
    : extension
      ? extension.query
      : id === 'quota'
        ? 'analysis.quota'
        : 'analysis.usage'
  const quotas = name?.includes('quota')
  const source = quotas ? quota : usage
  const properties = name && findAction(actions, name)?.capability.input_schema?.properties
  // Never silently widen a report when switching to a view that cannot represent its filters.
  const unsupported = (source.channel === 'gateway' && (
    !channels(properties?.channel) ||
    ((name === 'telemetry.summary' || name === 'telemetry.history') && !gatewayReader(actions, name))
  )) || Object.keys(source).some(
    (k) => !['from', 'to', 'utc_offset_minutes'].includes(k) && !properties?.[k],
  )
  const scope = source
  const key = JSON.stringify([id, source])
  return (
    <div className="reports">
      <section className="panel report-selector">
        <label className="report-select">
          报表视图
          <select value={id} onChange={(e) => select(e.target.value)}>
            <optgroup label="内置报表">
              <option value="usage">用量分析</option>
              <option value="performance">响应性能</option>
              <option value="quota">配额周期</option>
              {simulation && <option value="simulation">离线路由比较</option>}
            </optgroup>
            {options.length > 0 && (
              <optgroup label="插件报表">
                {options.map((v) => (
                  <option key={v.key} value={v.key}>
                    {v.title} · {v.plugin}
                  </option>
                ))}
              </optgroup>
            )}
          </select>
        </label>
        {name && <Filters key={id} query={name} scope={source} update={quotas ? changeQuota : changeUsage} />}
      </section>
      {id !== selected && <Notice>先前选择的报表已停用，正在展示用量分析。</Notice>}
      {!node.online ? (
        <Empty title="节点离线，暂时无法读取账本" />
      ) : simulate ? (
        <Simulation key={node.id} />
      ) : !name ? (
        <Notice>{extension?.reason}</Notice>
      ) : !reviewed(actions, name) ? (
        <Empty title={'此节点缺少已启用并完成绑定的公开查询 ' + name + ' v1'}>
          <a href="#plugins">检查插件</a> · <a href="#usage">查看账本</a>
        </Empty>
      ) : unsupported ? (
        <Notice>此查询不支持当前的部分筛选条件。请打开“筛选报表”并确认新范围。</Notice>
      ) : scope.from >= scope.to ? (
        <Empty title="请将开始日期设为今天或更早" />
      ) : extension ? (
        <Extension key={key} view={extension} scope={scope} />
      ) : id === 'quota' ? (
        <QuotaReport key={key} scope={scope} />
      ) : (
        <UsageReport
          key={key}
          scope={scope}
          performance={id === 'performance'}
          prefs={supportsRules ? prefs : undefined}
        />
      )}
    </div>
  )
}
