import { useRef, useState } from 'react'
import { useRead } from '../dashboard'
import { DataState, Empty, Panel, number } from '../ui'
import { Pages, pageSize } from '../UsagePages'
import { PromptGroups } from '../SourceInfo'
import { QueryInfo } from './Scope'
import { PerformanceSummary, Rankings, Summary } from './Rankings'
import { DisplaySettings } from './DisplaySettings'
import { projections, type useDisplay } from './display'
import { costSummary, usd } from './data'
import { Requests, type Drill } from './Requests'
import { Trend } from './Trend'
import type { Scope } from './dates'
import type { Report } from './data'

const groups = {
  model: '按模型',
  node: '按节点对比',
  node_model: '按节点和模型',
  app: '按应用',
  account: '按账号',
  provider: '按供应商',
}
export function UsageReport({
  scope,
  performance,
  prefs,
}: {
  scope: Scope
  performance: boolean
  prefs?: ReturnType<typeof useDisplay>
}) {
  const [group, setGroup] = useState(performance ? 'node_model' : 'model')
  const [grain, bucket] = useState('day')
  const [offset, page] = useState(0)
  const [drill, setDrill] = useState<Drill>()
  const [editing, edit] = useState(false)
  const [exact, compare] = useState(false)
  const display = ['model', 'node', 'node_model'].includes(group) ? prefs?.display : undefined
  const target = useRef<HTMLDivElement>(null)
  const input = {
    ...scope,
    ...(display && !exact ? { display } : {}),
    group_by: group,
    granularity: grain,
    offset,
    limit: pageSize,
  }
  const query = useRead<Report>('analysis.usage', input)
  const data = query.data
  function select(d: Drill) {
    setDrill(d)
    target.current?.scrollIntoView?.({ block: 'start' })
    target.current?.focus()
  }
  function regroup(v: string) {
    page(0)
    setGroup(v)
    setDrill(undefined)
  }
  return (
    <>
      <QueryInfo name="analysis.usage" input={input} />
      <PromptGroups count={data?.performance?.prompt_model_groups} performance={performance} />
      {query.error && grain !== 'day' && (
        <button className="link" onClick={() => bucket('day')}>
          恢复按日统计
        </button>
      )}
      <DataState query={query}>
        {data &&
          (performance ? (
            <PerformanceSummary data={data.performance} />
          ) : (
            <>
              <Summary data={data.total} details={data.details} daily={data.daily} aggregate={!!data.performance?.prompt_model_groups} />
              <Trend
                data={data}
                input={input}
                scope={scope}
                grain={grain}
                change={(v) => {
                  bucket(v)
                  setDrill(undefined)
                }}
                drill={select}
              />
            </>
          ))}
      </DataState>
      <Panel
        title={performance ? '性能对比' : group === 'node' ? '跨机费用对比' : '费用排行'}
        extra={
          <div className="report-options">
            {prefs && (
              <button className="link" onClick={() => edit(true)}>
                展示规则
              </button>
            )}
            {data && <small>共 {number(data.group_count)} 组</small>}
            <select aria-label="分组方式" value={group} onChange={(e) => regroup(e.target.value)}>
              {Object.entries(groups).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </div>
        }
      >
        {display && (
          <div className="panel-note report-options">
            <strong>
              {exact ? '原始精确分组' : (display.candidate ? '候选试算 · ' : '') + projections[display.view]}
            </strong>
            <button
              className="link"
              onClick={() => {
                compare(!exact)
                page(0)
                setDrill(undefined)
              }}
            >
              {exact ? '返回展示规则' : '与原始分组对比'}
            </button>
            {!exact && !!data?.hidden_count && (
              <span>
                已隐藏 {number(data.hidden_count)} 组，包含 {number(data.hidden_total?.requests)} 次请求 ·{' '}
                {data.hidden_total ? costSummary(data.hidden_total, usd(data.hidden_total.cost_usd)) : '—'}
              </span>
            )}
          </div>
        )}
        {data &&
          (data.groups.length ? (
            <Rankings
              rows={data.groups}
              base={offset}
              performance={performance}
              scope={scope}
              select={select}
            />
          ) : (
            <Empty title="当前范围内没有分组" />
          ))}
        <Pages offset={offset} more={data?.has_more} onChange={page} />
        <div className="panel-note">
          {performance
            ? '仅统计明细请求。耗时为样本均值，覆盖率按明细请求数计算。后续间隔需要至少两个输出 Token。失败率按已知结果计算。'
            : (display && !exact ? '优先使用指定排序值，其余按已知费用降序。' : '按已知费用降序排列。') +
              '横条与本页最高费用比较。缓存读取占比为读取量除以未缓存输入、读取量及写入量之和。'}
        </div>
      </Panel>
      {editing && prefs && (
        <DisplaySettings
          prefs={{
            ...prefs,
            apply: (d, r) => {
              prefs.apply(d, r)
              page(0)
              compare(false)
              setDrill(undefined)
            },
          }}
          close={() => edit(false)}
        />
      )}
      <div tabIndex={-1} ref={target} className="report-drill">
        <Requests scope={scope} drill={drill} clear={() => setDrill(undefined)} />
      </div>
    </>
  )
}
