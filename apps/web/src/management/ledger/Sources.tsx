import { useId, useState, type FormEvent } from 'react'
import type { Fields } from '../../contracts'
import { sourceName } from '../../applications'
import { useDashboard } from '../../dashboard'
import { observedAt, SourceNode } from '../../DeliverySources'
import { stamp } from '../../analysis/dates'
import { maintenanceInput, metrics, metricKeys, type Impact } from '../../ledger/maintenance'
import { Pages } from '../../UsagePages'
import { Notice, Pending, Table, number } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { LedgerReview } from './LedgerReview'
import { granted, useLedger, type Evidence, type List } from './data'

interface Filter {
  app: string
  source?: string
  from?: number
  to?: number
}

interface Source {
  node: string
  channel: 'sessions' | 'gateway' | 'quota'
  source: string
  rank: number
  first_at: number
  last_at: number
  raw_rows: number
  detail_rows: number
  daily_rows: number
  visible_rows: number
  excluded_rows: number
}

interface Witness {
  node: string
  id: string
  at: number
  end?: number
  source: string
  rank: number
  requests: number
  tokens_known: boolean
  cost_kind: string
  cost_usd?: string
}

interface Exclusion {
  excluded: Witness
  witness?: Witness
  reason: string
}

const date = (value?: number) => value == null ? '' : stamp(value, 0, true)
const channels = { sessions: '会话', gateway: '网关', quota: '配额' }
const reasons = new Map([
  ['higher_priority_overlap', '更高优先级的历史记录覆盖'],
  ['covered_by_day', '已计入日汇总'],
  ['proxy_match_600s', '与前后 600 秒内的代理记录匹配'],
])

function Total({ filter }: { filter: Filter }) {
  const result = useLedger<Evidence & { sessions: Impact['before']; gateway: Impact['before'] }>(
    'ledger.summary', { ...filter })
  const summary = result.data
  if (result.error) return <Notice>{managementError(result.error)}</Notice>
  if (!summary) return <Pending />
  const display = (value: number | string) => typeof value === 'number' ? number(value) : value
  return (
    <details>
      <summary className="cursor-pointer">核对用量与金额</summary>
      <small>已知金额与 Token 仅汇总已测量部分，未知请求另计。会话和网关分别统计。</small>
      <Table columns={['范围内统计', '会话与导入', '网关']}>
        {metricKeys.map(key => (
          <tr key={key}><td>{metrics[key]}</td><td>{display(summary.sessions[key])}</td>
            <td>{display(summary.gateway[key])}</td></tr>
        ))}
      </Table>
    </details>
  )
}

function Explanation({ item }: { item: Witness }) {
  return (
    <span className="stack [overflow-wrap:anywhere]">
      <strong>{sourceName(item.source)} · {number(item.requests)} 次</strong>
      <small>{observedAt(item.at)}{item.end && ' 至 ' + observedAt(item.end)}</small>
      <small>{item.tokens_known ? '有计量' : '用量未知'} · {item.cost_usd == null ? '费用未知' : item.cost_usd + ' 美元'}</small>
      <small>{item.id}</small>
    </span>
  )
}

function Exclusions({ filter }: { filter: Filter }) {
  const [offset, page] = useState(0)
  const exclusions = useLedger<List<Exclusion>>('ledger.exclusions', { ...filter, offset })
  const data = exclusions.data
  if (exclusions.error) return <Notice>{managementError(exclusions.error)}</Notice>
  if (!data) return <Pending />
  return (
    <details>
      <summary className="cursor-pointer">核对报表排除项</summary>
      <small>排除项仍保存在目标账本。下列记录不重复计入会话报表。</small>
      {!data.items.length ? <p className="helper">本页没有排除项。</p> :
        <Table columns={['来源节点', '排除项', '原因', '覆盖依据']}>
          {data.items.map(({ excluded, witness, reason }, index) => (
            <tr key={index}>
              <td><SourceNode id={excluded.node} /></td><td><Explanation item={excluded} /></td>
              <td>{reasons.get(reason) ?? '原因待核对'}</td>
              <td>{witness ? <Explanation item={witness} /> : '缺少依据'}</td>
            </tr>
          ))}
        </Table>}
      <Pages offset={offset} more={data.has_more} onChange={page} />
    </details>
  )
}

function Maintenance({ filter, data, busy }: { filter: Filter; data: List<Source>; busy: boolean }) {
  const { allowed, preview, scopes } = useControl()
  const [result, show] = useState<{ id: string; review: Fields }>()
  const [error, fail] = useState('')
  const permit = (id: string) => allowed(id) && granted(scopes, id, filter.app)
  const compact = permit('ledger.compact')
  const purge = permit('ledger.purge')
  if (!compact && !purge) return <small>当前委托未开放压缩或清理。</small>
  const complete = filter.source && filter.from != null && filter.to != null
  function plan(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!complete || busy) return
    fail('')
    show(undefined)
    try {
      const { node, mode, ...fields } = maintenanceInput(new FormData(event.currentTarget))
      const id = 'ledger.' + mode
      if (!permit(id)) throw new Error('未授予所选操作权限。')
      void preview(id, { ...fields, source: node, stamp: data.stamp, generation: data.generation },
        review => show({ id, review }))
    } catch (failure) {
      fail(failure instanceof Error ? failure.message : '请检查所选的维护范围。')
    }
  }
  return (
    <section aria-label="账本维护" className="grid min-w-0 gap-3 border-t border-slate-200 pt-4">
      <strong>压缩与清理</strong>
      <small>操作不可撤销。请先备份。压缩以日汇总替代明细，清理删除所选明细与日汇总。保留配额和去重标记。</small>
      {!complete ? <small>先选择一个来源节点和 1 至 366 个完整 UTC 日，核对来源后再选择操作。</small> :
        <form className="grid min-w-0 gap-3" onSubmit={plan}>
          <input type="hidden" name="app" value={filter.app} />
          <input type="hidden" name="node" value={filter.source} />
          <input type="hidden" name="from" value={date(filter.from)} />
          <input type="hidden" name="to" value={date(filter.to)} />
          <small className="[overflow-wrap:anywhere]">来源 {filter.source} · {filter.app} · UTC {date(filter.from)} 至 {date(filter.to)}（不含）</small>
          <div className="flex flex-wrap items-end gap-3">
            <label className="field">处理方式
              <select name="mode" required defaultValue="">
                <option value="">请选择</option>
                {compact && <option value="compact">压缩为日汇总</option>}
                {purge && <option value="purge">清理所选记录</option>}
              </select>
            </label>
            <label className="field">渠道
              <select name="channel" required defaultValue="">
                <option value="">请选择</option>
                <option value="sessions">本地会话与导入</option><option value="gateway">网关实测</option>
              </select>
            </label>
            <label className="field">保留最近完整天数
              <input type="number" min="1" max="36500" required defaultValue={30} name="retain_days" />
            </label>
            <button className="btn" disabled={busy}>预演账本维护</button>
          </div>
        </form>}
      {error && <Notice>{error}</Notice>}
      {result && <section aria-label="维护回执"><LedgerReview {...result} /></section>}
    </section>
  )
}

function Records({ filter, dirty }: { filter: Filter; dirty: boolean }) {
  const [offset, page] = useState(0)
  const source = useLedger<List<Source>>('ledger.sources', { ...filter, offset })
  const data = source.data
  if (source.error) return <Notice>{managementError(source.error)}</Notice>
  if (!data) return <Pending />
  return (
    <>
      {dirty && <Notice>筛选条件已更改。请先核对来源，下方仍显示上次查询。</Notice>}
      {!data.items.length ? <p className="helper">本页没有已保存记录。</p> :
        <Table columns={['来源节点', '渠道与来源', '明细 / 日汇总', '可见 / 保存', '排除', '首末观测']}>
          {data.items.map((s, i) => (
            <tr key={i}>
              <td><SourceNode id={s.node} /></td><td>{channels[s.channel]} · {sourceName(s.source)}</td>
              <td>{number(s.detail_rows)} / {number(s.daily_rows)}</td>
              <td>{number(s.visible_rows)} / {number(s.raw_rows)}</td><td>{number(s.excluded_rows)}</td>
              <td>{observedAt(s.first_at)}<br />{observedAt(s.last_at)}</td>
            </tr>
          ))}
        </Table>}
      <Pages offset={offset} more={data.has_more} onChange={page} />
      <Total filter={filter} />
      <Exclusions filter={filter} />
      <Maintenance filter={filter} data={data} busy={dirty || source.isFetching} />
    </>
  )
}

export function Sources({ app }: { app: string }) {
  const { nodes } = useDashboard()
  const [filter, update] = useState<Filter>({ app })
  const [error, fail] = useState('')
  const [dirty, mark] = useState(false)
  const suggestions = useId()
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    const value = (key: string) => String(data.get(key) || '').trim()
    const parse = (key: string) => value(key) ? Date.parse(value(key) + 'T00:00:00Z') / 1000 : undefined
    const from = parse('from')
    const to = parse('to')
    if (date(from) !== value('from') || date(to) !== value('to') || (to != null && to <= (from ?? 0))) {
      fail('请检查 UTC 日期范围。截止日必须晚于起始日。')
      return
    }
    fail('')
    update({ app, source: value('node') || undefined, from, to })
    mark(false)
  }
  return (
    <section className="grid min-w-0 gap-3" aria-label="账本来源与维护">
      <form className="flex flex-wrap items-end gap-2" onSubmit={submit} onChange={() => mark(true)}>
        <label className="field min-w-0 flex-1">来源节点 ID
          <input name="node" list={suggestions} maxLength={256} placeholder="全部，含历史节点" />
          <datalist id={suggestions}>{nodes.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}</datalist>
        </label>
        <label className="field">UTC 起始日<input type="date" name="from" min="1970-01-01" /></label>
        <label className="field">UTC 截止日（不含）<input type="date" name="to" min="1970-01-02" /></label>
        <button className="btn">核对来源</button>
      </form>
      {error && <Notice>{error}</Notice>}
      <Records key={JSON.stringify(filter)} filter={filter} dirty={dirty} />
    </section>
  )
}
