import { useState } from 'react'
import { appName } from '../contracts'
import { useRead } from '../dashboard'
import { Pages, pageSize } from '../UsagePages'
import { DataState, Empty, Panel, Table, number } from '../ui'
import type { TargetRef } from '../quota'
import { Chart } from './Chart'
import { knownAmount, knownCost, type Totals } from './data'
import { stamp, type Scope } from './dates'
import { QueryInfo } from './Scope'

interface Measurement {
  at: number
  percent: number | null
  remaining: number | null
  used: number | null
  total: number | null
  reset_at: number | null
}
interface Cycle {
  from: number
  to: number
  reset_at: number | null
  partial_start: boolean
  samples: number
  first_at: number
  last_at: number
  last_percent: number | null
  peak_percent: number | null
  percent_per_hour: number | null
  remaining_per_hour: number | null
  exhausted_at: number | null
  observed_exhaustion: boolean
  reason: string | null
  cost: Totals | null
}
interface Series {
  node: string
  app: string
  provider: string
  target_v2?: TargetRef | null
  replaced_at?: number | null
  account_alias?: string
  key: string
  label: string
  unit: string | null
  points: Measurement[]
  point_count: number
  current: Cycle | null
  previous: Cycle | null
}
type History = {
  as_of: number
  series: Series[]
  series_count: number
  has_more: boolean
  failed_observations: number
}

const labels = { percent: '已用比例', remaining: '剩余额度', used: '已用额度', total: '总额度' }
const amount = (v: number | null, unit: string) =>
  v == null ? '—' : v.toLocaleString('zh-CN', { maximumSignificantDigits: 7 }) + unit
const seriesId = (s: Series) =>
  JSON.stringify([s.node, s.app, s.provider, s.key, s.unit, s.target_v2, s.replaced_at])
const title = (s: Series) =>
  [s.label || s.key, s.unit, s.node, appName(s.app), s.provider, s.target_v2?.id, s.target_v2?.revision]
    .filter(Boolean)
    .join(' · ')

function Speed({ cycle, unit }: { cycle: Cycle; unit: string }) {
  if (cycle.percent_per_hour != null) return amount(cycle.percent_per_hour, ' 个百分点')
  return amount(cycle.remaining_per_hour, unit)
}

function Cycles({ series, offset }: { series: Series; offset: number }) {
  return (
    <>
      <Table columns={['周期', '样本与末次观测', '末次 / 峰值', '每小时消耗', '周期已知费用', '耗尽时间']}>
        {[series.current, series.previous].map(
          (cycle, i) =>
            cycle && (
              <tr key={i}>
                <td>
                  <div className="stack">
                    <strong>
                      {i ? '上周期' : '本周期'}
                      {cycle.partial_start ? ' · 部分' : ''}
                    </strong>
                    <small>
                      {stamp(cycle.from, offset)} 至 {stamp(cycle.to, offset)}
                    </small>
                    {cycle.reset_at != null && <small>重置于 {stamp(cycle.reset_at, offset)}</small>}
                  </div>
                </td>
                <td>
                  <div className="stack">
                    {number(cycle.samples)} 个样本<small>{stamp(cycle.last_at, offset)}</small>
                  </div>
                </td>
                <td>
                  {amount(cycle.last_percent, '%')} / {amount(cycle.peak_percent, '%')}
                </td>
                <td>
                  <Speed cycle={cycle} unit={series.unit ?? ''} />
                </td>
                <td>
                  {cycle.cost ? (
                    <div className="stack">
                      <span title={knownAmount(cycle.cost)}>{knownCost(cycle.cost)}</span>
                      <small>
                        {number(cycle.cost.requests)} 次 · {number(cycle.cost.unknown_requests)} 次费用未知
                      </small>
                    </div>
                  ) : (
                    <small>缺少身份依据</small>
                  )}
                </td>
                <td className="wrap">
                  {cycle.exhausted_at != null ? (
                    <span>
                      {cycle.observed_exhaustion ? '已观测到耗尽' : '预计耗尽'} ·{' '}
                      {stamp(cycle.exhausted_at, offset)}
                    </span>
                  ) : (
                    <span>不预测 · {cycle.reason ?? '没有足够样本'}</span>
                  )}
                </td>
              </tr>
            ),
        )}
      </Table>
      {series.replaced_at != null ? (
        <div className="panel-note">目标已于 {stamp(series.replaced_at, offset)} 换绑，原绑定不再预测。</div>
      ) : (
        !series.current && <div className="panel-note">最近一次重置后没有新样本，本周期不预测。</div>
      )}
      {!series.previous && <div className="panel-note">所选范围没有上周期样本，无法比较。</div>}
      <div className="panel-note">
        部分周期从可见的首个样本起算。费用只包括周期范围内同一节点、应用且身份可核实的记录。同一身份各指标的周期费用不可相加。
      </div>
    </>
  )
}

function Curve({ series: s, offset }: { series: Series; offset: number }) {
  const available = (Object.keys(labels) as (keyof typeof labels)[]).filter((k) =>
    s.points.some((p) => p[k] != null),
  )
  const [field, pick] = useState(available[0])
  const key = available.includes(field) ? field : available[0]
  const unit = key === 'percent' ? '%' : s.unit ? ' ' + s.unit : ''
  const points = s.points.map((v, i) => {
    const prev = s.points[i - 1]
    const reset = prev?.reset_at
    const gap = reset ? 3600 : 600
    const breakBefore =
      !!prev &&
      (v.at - prev.at > gap ||
        (!!reset && (v.at >= reset || (!!v.reset_at && Math.abs(v.reset_at - reset) > 60))))
    return {
      from: v.at,
      label: stamp(v.at, offset),
      value: v[key] ?? null,
      tooltip: labels[key] + ' ' + amount(v[key] ?? null, unit),
      breakBefore,
    }
  })
  const start = points[0]?.from,
    end = points.at(-1)?.from ?? start
  return (
    <>
      <Panel
        title="历史曲线"
        extra={
          <div className="report-options">
            <small>
              {number(s.point_count)} 个样本
              {s.point_count > s.points.length ? ' · 绘制 ' + s.points.length + ' 个点' : ''}
            </small>
            {!!available.length && (
              <select value={key} aria-label="曲线指标" onChange={(e) => pick(e.target.value as typeof key)}>
                {available.map((v) => (
                  <option key={v} value={v}>
                    {labels[v]}
                  </option>
                ))}
              </select>
            )}
          </div>
        }
      >
        <details className="report-query">
          <summary>
            {s.label} · {s.key} · {appName(s.app)} · 查看曲线来源
          </summary>
          <div>{title(s)}</div>
          {s.target_v2?.account_ref && <span> · 账号 {s.target_v2.account_ref}</span>}
          {s.target_v2?.plan && <span> · 套餐 {s.target_v2.plan}</span>}
        </details>
        <Chart
          title={s.label + '历史曲线'}
          points={points}
          ceiling={key === 'percent' ? 100 : 0}
          start={start === end ? start - 1 : start}
          end={start === end ? end + 1 : end}
        />
        {start !== end && (
          <div className="panel-note report-extent">
            <span>{stamp(start, offset)}</span>
            <span>{stamp(end, offset)}</span>
          </div>
        )}
      </Panel>
      <Panel title="周期对比" extra={<small>已用比例及费用</small>}>
        <Cycles series={s} offset={offset} />
      </Panel>
    </>
  )
}

export function QuotaReport({ scope }: { scope: Scope }) {
  const [offset, page] = useState(0)
  const [selected, pick] = useState('')
  const input = { ...scope, limit: pageSize, offset }
  const query = useRead<History>('analysis.quota', input)
  const data = query.data
  const current = data?.series.find((s) => seriesId(s) === selected) ?? data?.series[0]
  return (
    <>
      <QueryInfo name="analysis.quota" input={input} />
      <Panel
        title="配额历史"
        extra={
          data && (
            <small>
              {data.series_count} 条曲线 · {data.failed_observations} 次失败观测
            </small>
          )
        }
      >
        <div className="panel-note">
          {data?.as_of != null && <>统计至 {stamp(data.as_of - 1, scope.utc_offset_minutes)}。</>}
          仅读取账本中的历史样本，失败观测不计入曲线。
        </div>
        <DataState query={query}>
          {data && current ? (
            <label className="report-select report-series">
              选择曲线
              <select value={seriesId(current)} onChange={(e) => pick(e.target.value)}>
                {data.series.map((s, i) => (
                  <option key={seriesId(s)} value={seriesId(s)}>
                    {i + offset + 1}.{' '}
                    {s.replaced_at != null && stamp(s.replaced_at, scope.utc_offset_minutes) + ' 换绑前 · '}
                    {title(s)} · {s.key}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <Empty title="没有可比较的成功样本，暂不预测" />
          )}
        </DataState>
        <Pages
          offset={offset}
          more={data?.has_more}
          onChange={(x) => {
            page(x)
            pick('')
          }}
        />
      </Panel>
      {current && <Curve key={seriesId(current)} series={current} offset={scope.utc_offset_minutes} />}
    </>
  )
}
