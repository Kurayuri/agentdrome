import { useState } from 'react'
import { useRead } from '../dashboard'
import { DataState, Empty, Panel, number } from '../ui'
import { Chart } from './Chart'
import { costSummary, hasPrice, measured, tokens, usd, type Bucket, type Report, type Totals } from './data'
import { day, intersection, stamp, type Scope } from './dates'
import type { Drill } from './Requests'

const metrics = { requests: '请求数', tokens: '已知 Token', cost: '已知费用（美元）' }
type Metric = keyof typeof metrics
function value(t: Totals, m: Metric) {
  if (m === 'tokens') return measured(t) ? tokens(t) : null
  if (m === 'cost') return hasPrice(t) ? Number(t.cost_usd) : null
  return t.requests
}
function describe({ total, performance }: Bucket, metric: Metric) {
  const groups = performance?.prompt_model_groups
  const label = metric === 'requests' && groups ? '计量总数' : metrics[metric]
  const text = metric === 'cost'
    ? costSummary(total, usd(total.cost_usd))
    : number(value(total, metric) ?? undefined) + ' ' + label
  return groups ? text + ' · 含 ' + number(groups) + ' 条提示词 × 模型汇总' : text
}
const grains = { hour: '小时', day: '日', week: '周', month: '月' }
type Select = (drill: Drill) => void
type Props = { scope: Scope; metric: Metric; drill: Select }

function focus(bucket: Bucket, scope: Scope): Drill {
  const filters = intersection(scope, bucket)
  const label =
    stamp(filters.from, scope.utc_offset_minutes).slice(0, 16) +
    ' 至 ' +
    stamp(filters.to, scope.utc_offset_minutes).slice(0, 16) +
    '（不含）'
  return { label, filters }
}

function Calendar({ scope, metric, drill, input }: { input: Scope } & Props) {
  const history = useRead<Report>('analysis.usage', { ...input, granularity: 'day' })
  const range = (scope.to - scope.from) / day
  const days = history.data?.trend ?? []
  const samples = days.map((d) => value(d.total, metric)).filter((n) => n != null)
  const max = samples.length ? Math.max(...samples) : null
  const index = new Map(days.map((d) => [d.from, d]))
  const weekday = (new Date((scope.from + scope.utc_offset_minutes * 60) * 1000).getUTCDay() + 6) % 7
  return (
    <DataState query={history}>
      <div className="report-calendar">
        {['一', '二', '三', '四', '五', '六', '日'].map((d) => (
          <small key={d}>周{d}</small>
        ))}
        {Array.from({ length: weekday }, (_, i) => (
          <span key={-1 - i} />
        ))}
        {Array.from({ length: range }, (_, i) => {
          const at = scope.from + i * day,
            bucket = index.get(at),
            label = stamp(at, scope.utc_offset_minutes, true)
          const n = bucket ? value(bucket.total, metric) : null
          const intensity = n == null ? 'unknown' : max ? Math.ceil((4 * n) / max) : 0
          const title = label + ' · ' + (bucket ? describe(bucket, metric) : '无归入当日的数据')
          return (
            <button
              key={at}
              data-level={bucket ? intensity : 'empty'}
              title={title}
              aria-label={title}
              disabled={!bucket}
              onClick={() => bucket && drill(focus(bucket, scope))}
            >
              {i === 0 || label.endsWith('-01') ? label.slice(5).replace('-', '/') : label.slice(8)}
            </button>
          )
        })}
      </div>
      {history.data?.unbucketed.requests !== 0 && (
        <div className="panel-note">
          {number(history.data?.unbucketed.requests)} 次请求来自跨日汇总，无法放入单日。
        </div>
      )}
      <div className="panel-note report-key">
        <span>少</span>
        {[0, 1, 2, 3, 4].map((n) => (
          <i key={n} data-level={n} />
        ))}
        <span>多</span>
        <i data-level="empty" />
        无记录
        {days.some((d) => value(d.total, metric) == null) && (
          <>
            <i data-level="unknown" />
            未知
          </>
        )}
        <span>最高 {max == null ? '—' : formatMaximum(max, metric)}</span>
      </div>
    </DataState>
  )
}

function formatMaximum(value: number, metric: Metric) {
  return metric === 'cost' ? usd(value) : number(value)
}

export function Trend({
  data,
  input,
  scope,
  grain,
  change,
  drill,
}: {
  data: Report
  scope: Scope
  input: Scope
  grain: string
  change: (v: string) => void
  drill: Select
}) {
  const [metric, choose] = useState<Metric>('requests')
  const labels = data.performance?.prompt_model_groups ? { ...metrics, requests: '计量总数' } : metrics
  const points = data.trend.map((b) => {
    const { from, to } = intersection(scope, b)
    const label = stamp(from, scope.utc_offset_minutes, grain !== 'hour')
    return { from, to, label, tooltip: describe(b, metric), value: value(b.total, metric) }
  })
  return (
    <div className="report-trends">
      <Panel
        title="用量趋势"
        extra={
          <div className="report-options">
            <select aria-label="趋势指标" value={metric} onChange={(e) => choose(e.target.value as Metric)}>
              {Object.entries(labels).map(([k, l]) => (
                <option key={k} value={k}>
                  {l}
                </option>
              ))}
            </select>
            <select aria-label="趋势粒度" value={grain} onChange={(e) => change(e.target.value)}>
              {Object.entries(grains).map(([k, l]) => (
                <option key={k} value={k}>
                  {l}
                </option>
              ))}
            </select>
          </div>
        }
      >
        <Chart
          key={grain}
          title={'用量趋势 · ' + labels[metric]}
          points={points}
          start={scope.from}
          end={scope.to}
          bars
          drill={(i) => drill(focus(data.trend[i], scope))}
        />
        <div className="report-dates report-extent">
          <span>{stamp(scope.from, scope.utc_offset_minutes, true)}</span>
          <span>{stamp(scope.to - 1, scope.utc_offset_minutes, true)}</span>
        </div>
        <div className="panel-note">
          空白时段缺少可归入该时段的记录。选取柱形查看请求。
          {data.unbucketed.requests > 0 && (
            <strong>
              {' '}
              {number(data.unbucketed.requests)} 次请求来自无法拆分的日汇总，只计入合计与排行。
            </strong>
          )}
        </div>
      </Panel>
      <Panel title="日历热力图" extra={<small>{labels[metric]}</small>}>
        {scope.to - scope.from <= 366 * day ? (
          <Calendar scope={scope} input={input} metric={metric} drill={drill} />
        ) : (
          <Empty title="查看日历请将日期范围缩短到 366 天以内" />
        )}
      </Panel>
    </div>
  )
}
