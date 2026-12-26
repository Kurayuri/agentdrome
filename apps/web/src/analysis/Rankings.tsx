import { appName, findAction, record, type Fields, type Schema } from '../contracts'
import { useState } from 'react'
import { useDashboard } from '../dashboard'
import { Modal, Table, number } from '../ui'
import {
  hitRate,
  hasPrice,
  knownAmount,
  knownCost,
  measured,
  percent,
  tokens,
  usd,
  type Group,
  type Performance,
  type Totals,
} from './data'
import type { Drill } from './Requests'
import { supportsProviderScope } from './provider'

// Older provider rankings emitted the manual search field. It can match both
// an attributed row and an unrelated raw provider, so never drill using it.
const safeFilters = ['app', 'node', 'model', 'provider_ref', 'unbound_provider', 'account_ref', 'account_alias']
/** Supplements the selected report scope. Never accept a new channel, range or arbitrary input. */
export function drillInput(extra: unknown, scope: Fields, history?: Record<string, Schema>): Fields | null {
  if (!record(extra) || !Object.keys(extra).length) return null
  for (const [key, value] of Object.entries(extra)) {
    if (!safeFilters.includes(key) || typeof value !== 'string' || !value.length) return null
    if (Object.hasOwn(scope, key) && scope[key] !== value) return null
  }
  const result = { ...scope, ...extra }
  if (!supportsProviderScope(result, history)) return null
  if (result.account_ref && !(result.node && result.app)) return null
  if (result.account_alias && !result.account_map) return null
  return extra
}

export function Summary({
  data, details, daily, aggregate,
}: { data: Totals; details: Totals; daily: Totals; aggregate?: boolean }) {
  return (
    <dl className="panel report-cards">
      <div>
        <dt>{aggregate ? '计量总数' : '请求总数'}</dt>
        <dd>{number(data.requests)}</dd>
        <small>
          明细 {number(details.requests)} · 日汇总 {number(daily.requests)}
        </small>
      </div>
      <div>
        <dt>已知 Token</dt>
        <dd>{measured(data) ? number(tokens(data)) : '未返回'}</dd>
        <small>
          {data.unknown_token_requests
            ? number(data.unknown_token_requests) + ' 次请求缺计量'
            : '输出 ' + number(data.output)}
        </small>
      </div>
      <div>
        <dt>缓存读取占比</dt>
        <dd>{percent(hitRate(data))}</dd>
        <small>
          读取 {number(data.cache_read)} · 写入 {number(data.cache_write)}
        </small>
      </div>
      <div>
        <dt>已知费用</dt>
        <dd title={knownAmount(data)}>{knownCost(data)}</dd>
        {hasPrice(data) && (
          <small>
            记录 {usd(data.recorded_usd)} · 估算 {usd(data.estimated_usd)}
          </small>
        )}
        {!!data.unknown_requests && <small>{number(data.unknown_requests)} 次费用未知</small>}
      </div>
    </dl>
  )
}

function Duration({ value }: { value: Performance['latency_ms'] }) {
  return (
    <div className="stack">
      <strong>{value.average == null ? '—' : number(value.average) + ' ms'}</strong>
      <small>
        {number(value.samples)} 个样本 · {percent(value.coverage)}
      </small>
    </div>
  )
}

function Failure({ value: p }: { value: Performance }) {
  return (
    <div className="stack">
      <strong>{percent(p.failure_rate)}</strong>
      <small>
        {p.known_status ? number(p.failed) + ' / ' + number(p.known_status) : '无状态'} · 覆盖{' '}
        {percent(p.status_coverage)}
      </small>
    </div>
  )
}

export function PerformanceSummary({ data: p }: { data: Performance }) {
  return (
    <section className="panel report-cards">
      <div>
        端到端耗时
        <Duration value={p.latency_ms} />
      </div>
      <div>
        首 Token 时间
        <Duration value={p.first_token_ms} />
      </div>
      <div>
        后续 Token 间隔
        <Duration value={p.interval_ms} />
      </div>
      <div>
        失败率
        <Failure value={p} />
      </div>
    </section>
  )
}

function Sources({ row, scope, select }: { row: Group; scope: Fields; select: (d: Drill) => void }) {
  const [open, show] = useState(false)
  const { actions } = useDashboard()
  const history = findAction(actions, 'telemetry.history')?.capability.input_schema.properties
  const filters = drillInput(row.filter, scope, history)
  if (!row.members?.length || (row.members.length === 1 && row.members[0].label === row.label)) {
    return filters ? (
      <button className="link" onClick={() => select({ label: row.label, filters })}>
        查看记录
      </button>
    ) : (
      <small>{row.filter ? '无法精确下钻' : '归属不明'}</small>
    )
  }
  return (
    <>
      <button className="link" onClick={() => show(true)}>
        原始分组（{row.member_count ?? row.members.length}）
      </button>
      {open && (
        <Modal
          title={'原始分组 · ' + row.label}
          detail="选择原始名称，查看对应的账本记录。"
          onClose={() => show(false)}
        >
          <div className="modal-body">
            {row.members.map((m, i) => {
              const input = drillInput(m.filter, scope, history)
              return (
                <button
                  className="report-member link"
                  key={i}
                  disabled={!input}
                  onClick={() => {
                    show(false)
                    if (input) select({ label: m.label, filters: input })
                  }}
                >
                  {m.label}
                  {typeof input?.app === 'string' ? ' · ' + input.app : ''}
                </button>
              )
            })}
            {(row.member_count ?? 0) > row.members.length && (
              <small>仅展示前 {row.members.length} 个分组，可缩小报表范围查看更多。</small>
            )}
          </div>
        </Modal>
      )}
    </>
  )
}

export function Rankings({
  rows,
  base,
  scope,
  performance,
  select,
}: {
  rows: Group[]
  base: number
  scope: Fields
  performance: boolean
  select: (d: Drill) => void
}) {
  const countLabel = rows.some((row) => row.performance?.prompt_model_groups) ? '计量总数' : '请求数'
  const columns = performance
    ? ['分组', '明细请求', '端到端', '首 Token', '后续 Token 间隔', '失败率', '下钻']
    : ['分组', '已知费用', '费用未知', countLabel, '已知 Token', '缓存读取占比', '下钻']
  const max = Math.max(0, ...rows.filter((r) => hasPrice(r.total)).map((r) => Number(r.total.cost_usd)))
  return (
    <Table columns={columns}>
      {rows.map((row, i) => {
        const { label, total, performance: p } = row
        return (
          <tr key={i}>
            <td className="wrap">
              <span className="muted">{base + i + 1} · </span>
              <strong>{row.filter?.app === label ? appName(label) : label}</strong>
              {!!p?.prompt_model_groups && (
                <small className="block">{performance ? '已排除' : '含'} {number(p.prompt_model_groups)} 条提示词 × 模型汇总</small>
              )}
            </td>
            {performance
              ? [
                  <td key="count">{number(p.requests)}</td>,
                  <td key="latency">
                    <Duration value={p.latency_ms} />
                  </td>,
                  <td key="first">
                    <Duration value={p.first_token_ms} />
                  </td>,
                  <td key="interval">
                    <Duration value={p.interval_ms} />
                  </td>,
                  <td key="failed">
                    <Failure value={p} />
                  </td>,
                ]
              : [
                  <td key="cost">
                    <div className="stack">
                      <strong title={knownAmount(total)}>{knownCost(total)}</strong>
                      {max > 0 && hasPrice(total) && (
                        <meter
                          aria-label={label + ' 本页费用对比'}
                          max={max}
                          value={Number(total.cost_usd)}
                        />
                      )}
                    </div>
                  </td>,
                  <td key="unknown">{number(total.unknown_requests)} 次</td>,
                  <td key="count">{number(total.requests)}</td>,
                  <td key="tokens">
                    {measured(total) ? number(tokens(total)) : '—'}
                    {total.unknown_token_requests > 0 && (
                      <small> · 缺 {number(total.unknown_token_requests)} 次</small>
                    )}
                  </td>,
                  <td key="cache">{percent(hitRate(total))}</td>,
                ]}
            <td>
              <Sources row={row} select={select} scope={scope} />
            </td>
          </tr>
        )
      })}
    </Table>
  )
}
