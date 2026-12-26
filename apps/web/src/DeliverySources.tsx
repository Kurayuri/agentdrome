import { useId, useState, type FormEvent } from 'react'
import { appName, type Fields } from './contracts'
import { applicationIds } from './applications'
import { useDashboard, useRead } from './dashboard'
import { DataState, Notice, Table, number } from './ui'
import { Pages, pageSize } from './UsagePages'

interface Source {
  request_unit?: string
  proxy_matching?: string
  node: string
  app: string
  channel: 'sessions' | 'gateway' | 'quota'
  source: string
  rank: number
  first_at: number
  last_at: number
  raw_rows: number
  detail_rows: number
  daily_rows: number
  observations: number
  visible_rows: number
  excluded_rows: number
}
interface Sources {
  items: Source[]
  stamp: string
  has_more: boolean
}
const channel = { sessions: '会话', gateway: '网关', quota: '配额' }
const authority = ['原生采集', '旧版 Switch', '旧版本机账本', '旧版中心账本', '账本压缩 · UTC 日汇总']

export function observedAt(seconds?: number | null) {
  return seconds == null ? '—' : new Date(seconds * 1000).toLocaleString('zh-CN', { hour12: false })
}

export function SourceNode({ id }: { id: string }) {
  const { nodes, local } = useDashboard()
  const name = local.id === id ? local.name : nodes.find((n) => n.id === id)?.name
  return (
    <span className="stack">
      {name && <strong>{name}</strong>}
      <small className="mono">{id}</small>
    </span>
  )
}

function Filter({ change, busy }: { change: (value: Fields) => void; busy: boolean }) {
  const { nodes, actions } = useDashboard()
  const [error, setError] = useState('')
  const nodeId = useId()
  const appId = useId()
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    const read = (name: string) => String(data.get(name) ?? '').trim()
    const fields: Fields = {}
    for (const key of ['node', 'app']) if (read(key)) fields[key] = read(key)
    const date = (name: string) =>
      read(name) ? new Date(read(name) + 'T00:00:00').getTime() / 1000 : undefined
    const from = date('from'),
      to = date('to')
    if ((from != null && !(from >= 0)) || (to != null && !(to > (from ?? 0)))) {
      setError('请检查日期范围。结束日期须晚于起始日期。')
      return
    }
    if (from != null) fields.from = from
    if (to != null) fields.to = to
    setError('')
    change(fields)
  }
  return (
    <>
      <form className="delivery-filters" onSubmit={submit}>
        <label className="field">
          来源节点 ID
          <input name="node" list={nodeId} maxLength={256} placeholder="全部，含历史节点" />
        </label>
        <datalist id={nodeId}>
          {nodes.map((n) => (
            <option key={n.id} value={n.id}>
              {n.name}
            </option>
          ))}
        </datalist>
        <label className="field">
          来源应用 ID
          <input name="app" list={appId} maxLength={256} placeholder="全部应用" />
        </label>
        <datalist id={appId}>
          {applicationIds(actions).map((a) => (
            <option key={a} value={a}>
              {appName(a)}
            </option>
          ))}
        </datalist>
        <label className="field">
          起始日期
          <input name="from" type="date" min="1970-01-01" />
        </label>
        <label className="field">
          截止日期（不含）
          <input name="to" type="date" min="1970-01-01" />
        </label>
        <button disabled={busy} className="btn small">
          查询来源
        </button>
      </form>
      {error && <Notice>{error}</Notice>}
    </>
  )
}

export function DeliverySources() {
  const [filter, setFilter] = useState<Fields>({})
  const [offset, setOffset] = useState(0)
  const [stamp, setStamp] = useState<string>()
  const query = useRead<Sources>('telemetry.sources', { ...filter, limit: pageSize, offset })
  const { data } = query
  function change(fields: Fields) {
    setStamp(undefined)
    setOffset(0)
    if (offset === 0 && JSON.stringify(fields) === JSON.stringify(filter)) void query.refetch()
    setFilter(fields)
  }
  const drift = offset > 0 && stamp && data && data.stamp !== stamp
  return (
    <section aria-label="账本来源" className="delivery-section">
      <strong>账本来源</strong>
      <small>
        按本机时区筛选，只计完整落在范围内的日汇总。每份日汇总算一行。配额是历史观测，无法从会话重建。
      </small>
      <Filter change={change} busy={query.isFetching} />
      {drift && (
        <Notice>
          翻页期间账本已变化。
          <button className="link" onClick={() => change(filter)}>
            从第一页重新读取
          </button>
        </Notice>
      )}
      <DataState query={query} empty={data?.items.length === 0 ? '此范围尚无账本记录' : undefined}>
        <Table columns={['来源节点', '应用与渠道', '已存行数', '报表可见', '首末观测']}>
          {data?.items.map((row) => (
            <tr key={JSON.stringify([row.node, row.app, row.channel, row.source, row.rank])}>
              <td className="wrap">
                <SourceNode id={row.node} />
              </td>
              <td className="wrap">
                <span className="stack">
                  <strong>
                    {appName(row.app)} · {channel[row.channel]}
                  </strong>
                  <span>{row.source}</span>
                  {row.request_unit === 'prompt_model' && <small>提示词 × 模型 · 每轮可能含多次调用</small>}
                  {row.proxy_matching === 'aggregate_only' && <small>只匹配相同总量，逐次代理记录可能重叠</small>}
                  <small>{authority[row.rank] ?? '历史来源'}</small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {number(row.raw_rows)}
                  <small>
                    {row.channel === 'quota'
                      ? number(row.observations) + ' 次观测'
                      : number(row.detail_rows) + ' 明细 · ' + number(row.daily_rows) + ' 日汇总'}
                  </small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {number(row.visible_rows)}
                  {row.excluded_rows > 0 && <small>已排除 {number(row.excluded_rows)} 行</small>}
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {observedAt(row.first_at)}
                  {row.last_at !== row.first_at && <small>至 {observedAt(row.last_at)}</small>}
                </span>
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      <Pages
        offset={offset}
        more={data?.has_more}
        onChange={(next) => {
          if (offset === 0) setStamp(data?.stamp)
          setOffset(next)
        }}
      />
      {data?.items.some((row) => row.excluded_rows > 0) && (
        <small>
          排除行保留在账本中。可用本机命令 <code>agentdrome invoke telemetry.exclusions</code> 核对覆盖依据。
        </small>
      )}
    </section>
  )
}
