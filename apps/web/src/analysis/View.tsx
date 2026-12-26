import { useState } from 'react'
import { record, type Fields } from '../contracts'
import { useDashboard, useRead } from '../dashboard'
import { Pages, pageSize } from '../UsagePages'
import { DataState, Empty, Modal, Notice, Panel, Table, number } from '../ui'
import { ledgerInput, stamp, type Scope } from './dates'
import { costSummary, hasPrice, usd } from './data'
import { reviewed, valueAt, type Section, type View } from './views'
import { QueryInfo } from './Scope'

// Coverage belongs to the same aggregate as the amount, e.g. details, daily or total.
function coverage(row: Fields, path: string) {
  const prefix = path.slice(0, path.lastIndexOf('.') + 1)
  if (!['cost_usd', 'estimated_usd', 'recorded_usd'].includes(path.slice(prefix.length))) return
  const requests = valueAt(row, prefix + 'requests')
  const unknown_requests = valueAt(row, prefix + 'unknown_requests')
  if (typeof requests === 'number' && typeof unknown_requests === 'number')
    return { requests, unknown_requests }
}

function format(val: ReturnType<typeof valueAt>, f: Section['fields'][number], offset: number) {
  if (val == null) return '—'
  if (f.format === 'time') return typeof val === 'number' ? stamp(val, offset) : '—'
  if (f.format === 'usd') return usd(val)
  if (f.format === 'number') return Number.isFinite(Number(val)) ? number(Number(val)) : '—'
  return String(val)
}

function display(row: Fields, f: Section['fields'][number], offset: number) {
  const text = format(valueAt(row, f.path), f, offset)
  const counts = coverage(row, f.path)
  return counts ? costSummary(counts, text) : text
}

function Bars({ rows, section, offset }: { rows: Fields[]; section: Section; offset: number }) {
  const [label, amount] = section.fields
  const sizes = rows.map((row) => {
    const counts = coverage(row, amount.path)
    const value = valueAt(row, amount.path)
    return value == null || (counts && !hasPrice(counts)) ? NaN : Number(value)
  })
  const maximum = Math.max(1, ...sizes.filter(Number.isFinite))
  return (
    <div className="report-bars" aria-label={amount.label}>
      {rows.map((row, i) => (
        <div key={i}>
          <span>{display(row, label, offset)}</span>
          {Number.isFinite(sizes[i]) ? (
            <meter aria-label={amount.label} min={0} max={maximum} value={Math.max(0, sizes[i])} />
          ) : (
            <span />
          )}
          <strong>{display(row, amount, offset)}</strong>
        </div>
      ))}
    </div>
  )
}

function Content({ section, result, offset }: { section: Section; result: Fields; offset: number }) {
  const [selection, select] = useState<Fields>()
  const { type, title, fields } = section
  const list = section.rows === 'root' ? [result] : result[section.rows]
  if (!Array.isArray(list)) return <Notice>查询结果缺少数据集 {section.rows}，请检查插件版本。</Notice>
  const rows = list.slice(0, 100).filter(record)
  if (!rows.length) return <Empty title="筛选范围内没有记录" />
  const cells = (row: Fields) => fields.map((f) => display(row, f, offset))
  return (
    <>
      {type === 'cards' ? (
        rows.map((row, i) => (
          <dl key={i} className="report-cards">
            {cells(row).map((cell, j) => (
              <div key={j}>
                <dt>{fields[j].label}</dt>
                <dd>{cell}</dd>
              </div>
            ))}
          </dl>
        ))
      ) : type === 'chart' ? (
        <Bars rows={rows} section={section} offset={offset} />
      ) : type === 'detail' ? (
        <div className="report-detail-links">
          {rows.map((row, i) => (
            <button key={i} className="link" onClick={() => select(row)}>
              {i + 1} · {display(row, fields[0], offset)}
            </button>
          ))}
        </div>
      ) : (
        <Table columns={fields.map((f) => f.label)}>
          {rows.map((row, i) => (
            <tr key={i}>
              {cells(row).map((cell, j) => (
                <td className="wrap" key={j}>
                  {cell}
                </td>
              ))}
            </tr>
          ))}
        </Table>
      )}
      {list.length > 100 && (
        <div className="panel-note">
          展示已返回的 {list.length} 行中的前 100 行，请缩小筛选范围查看其余数据。
        </div>
      )}
      {selection && (
        <Modal title={title} onClose={() => select(undefined)}>
          <div className="modal-body">
            <dl className="facts">
              {cells(selection).map((cell, i) => (
                <div key={i}>
                  <dt>{fields[i].label}</dt>
                  <dd>{cell}</dd>
                </div>
              ))}
            </dl>
          </div>
        </Modal>
      )}
    </>
  )
}

export function Extension({ view, scope }: { view: View; scope: Scope }) {
  const { actions } = useDashboard()
  const [offset, page] = useState(0)
  const name = view.query
  const valid = !!name && reviewed(actions, name)
  const paging = name !== 'telemetry.summary'
  const input = {
    ...(name?.startsWith('analysis.') ? scope : ledgerInput(scope)),
    ...(paging ? { offset, limit: pageSize } : {}),
  }
  const query = useRead<Fields>(name ?? '', input, valid)
  if (!name || !valid) return <Notice>{view.reason ?? '此查询当前不可用。'}</Notice>
  return (
    <>
      <QueryInfo name={name} input={input} />
      <DataState query={query}>
        {query.data &&
          view.sections.map((s, i) => (
            <Panel key={i} title={s.title}>
              <Content key={offset} section={s} result={query.data!} offset={scope.utc_offset_minutes} />
            </Panel>
          ))}
        {paging && <Pages offset={offset} more={query.data?.has_more === true} onChange={page} />}
      </DataState>
    </>
  )
}
