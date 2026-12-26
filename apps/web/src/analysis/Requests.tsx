import { Fragment, useState, type FormEvent } from 'react'
import { appName, findAction, type Fields } from '../contracts'
import { promptModel, sourceName } from '../applications'
import { useDashboard, useRead } from '../dashboard'
import { Measurement } from '../ledger/Measurement'
import type { Detail } from '../ledger/records'
import { Pages, pageSize } from '../UsagePages'
import { DataState, Empty, Panel, Table, number, translate } from '../ui'
import { usd } from './data'
import { ledgerInput, stamp, type Scope } from './dates'
import { QueryInfo } from './Scope'
import { gatewayReader } from '../ledger/usage'
import { reviewed } from './views'
import { supportsProviderScope } from './provider'

const keys = { tier: '服务等级', effort: '推理强度', status: '请求状态' }
const hints = {
  tier: ['default', 'priority', 'fast', 'flex'],
  effort: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'],
  status: ['success', 'failed', 'cancelled', 'incomplete', 'ok', 'completed', 'error'],
}

function Rows({ scope }: { scope: Scope }) {
  const [selected, select] = useState<Detail>()
  const [offset, page] = useState(0)
  const [filters, apply] = useState<Fields>({})
  const input = { ...ledgerInput(scope), ...filters, limit: pageSize, offset }
  const query = useRead<{ records: Detail[]; has_more: boolean }>('telemetry.history', input)
  const data = query.data
  const countLabel = data?.records.some(promptModel) ? '计量总数' : '请求数'
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const form = new FormData(e.currentTarget)
    const filters: Fields = {}
    for (const key of Object.keys(keys)) {
      const val = String(form.get(key) ?? '').trim()
      if (val) filters[key] = val
    }
    page(0)
    apply(filters)
  }
  return (
    <>
      <form
        className="report-request-filters"
        onSubmit={submit}
        onReset={() => {
          apply({})
          page(0)
        }}
      >
        {(Object.keys(keys) as (keyof typeof keys)[]).map((k) => (
          <Fragment key={k}>
            <label className="field">
              {keys[k]}
              <input name={k} list={'request-' + k} maxLength={256} placeholder="全部" />
            </label>
            <datalist id={'request-' + k}>
              {hints[k].map((h) => (
                <option key={h} value={h}>
                  {translate(h)}
                </option>
              ))}
            </datalist>
          </Fragment>
        ))}
        <button className="btn" type="submit">
          筛选列表
        </button>
        <button className="link" type="reset">
          重置
        </button>
      </form>
      <div className="panel-note">
        仅筛选此列表，概览和图表保持不变。请求状态精确匹配原始结果字段。
        {Object.keys(filters).length > 0 && (
          <strong>
            {' '}
            已应用 ·{' '}
            {Object.entries(filters)
              .map(([k, v]) => keys[k as keyof typeof keys] + ' ' + v)
              .join(' / ')}
          </strong>
        )}
      </div>
      <DataState query={query} empty={data?.records.length === 0 ? '当前范围内没有记录' : undefined}>
        <Table
          columns={['日期与来源', '应用与模型', '服务等级', '推理强度', '状态', countLabel, '费用', '查看']}
        >
          {data?.records.map((row) => (
            <tr key={JSON.stringify([row.node, row.app, row.id])}>
              <td>
                <div className="stack">
                  {stamp(row.at, scope.utc_offset_minutes)}
                  <small>
                    {row.node} · {row.end ? '日汇总' : '明细'}
                  </small>
                  {row.source && <small title={row.source}>{sourceName(row.source)}</small>}
                </div>
              </td>
              <td className="wrap">
                <div className="stack">
                  {row.model}
                  <small>
                    {appName(row.app)} · {row.provider}
                  </small>
                </div>
              </td>
              <td>{row.tier ?? '—'}</td>
              <td>{row.effort ?? '—'}</td>
              <td>
                {row.metadata_v2?.outcome ? translate(row.metadata_v2.outcome) : (row.status_code ?? '—')}
              </td>
              <td>{number(row.requests)}{promptModel(row) && <small className="block">提示词 × 模型</small>}</td>
              <td title={row.cost_usd}>{usd(row.cost_usd)}</td>
              <td>
                <button className="link" onClick={() => select(row)}>
                  详情
                </button>
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      <Pages offset={offset} more={data?.has_more} onChange={page} />
      <QueryInfo name="telemetry.history" input={input} />
      {selected && (
        <Measurement
          row={selected}
          formatTime={(at) => stamp(at, scope.utc_offset_minutes)}
          close={() => select(undefined)}
        />
      )}
    </>
  )
}

export type Drill = { label: string; filters: Fields }
export function Requests({ scope, drill, clear }: { scope: Scope; drill?: Drill; clear: () => void }) {
  const { actions } = useDashboard()
  const history = findAction(actions, 'telemetry.history')?.capability.input_schema.properties
  const supportsSource = history?.source
  const selected = { ...scope, ...drill?.filters }
  return (
    <Panel
      title={drill ? '请求记录 · ' + drill.label : '请求记录'}
      extra={
        drill && (
          <button className="link" onClick={clear}>
            返回报表范围
          </button>
        )
      }
    >
      {scope.channel === 'gateway' && !gatewayReader(actions, 'telemetry.history') ? (
        <Empty title="当前账本不支持单独查询网关明细，无法按相同范围查看请求" />
      ) : !!scope.source && !supportsSource ? (
        <Empty title="当前账本不支持计量来源筛选，无法按相同范围查看请求" />
      ) : !supportsProviderScope(selected, history) ? (
        <Empty title="当前账本不支持精确的供应商筛选，无法按相同范围查看请求" />
      ) : reviewed(actions, 'telemetry.history') ? (
        <Rows key={JSON.stringify(drill)} scope={selected} />
      ) : (
        <Empty title="缺少公开只读的 telemetry.history v1，暂时无法查看请求" />
      )}
    </Panel>
  )
}
