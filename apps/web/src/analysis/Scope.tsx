import { useState, type FormEvent } from 'react'
import { Filter } from 'lucide-react'
import { appName, findAction, type Fields, type Schema } from '../contracts'
import { channels, gatewayNote, instanceHint, instanceLabel } from '../ledger/usage'
import { applicationIds, sourceLabels } from '../applications'
import { useDashboard } from '../dashboard'
import { Modal, Notice } from '../ui'
import { dateRange, day, lastMonth, offsetLabel, stamp, type Scope } from './dates'
import type { QueryName } from './views'

const labels = {
  node: '来源节点',
  app: '应用',
  account_ref: '账号引用',
  model: '模型',
  provider: '供应商或引用',
  instance: '实例',
  kind: '记录类型',
  channel: '用量来源',
  source: '计量来源 ID',
  target_id: '配额目标 ID',
  metric: '配额指标键',
}
type Key = keyof typeof labels
const names: Record<string, string> = {
  detail: '请求明细',
  daily: '日汇总',
  sessions: '本地会话与导入',
  gateway: '网关计量',
}
function available(id: QueryName, props: Record<string, Schema>) {
  const quota = id.includes('quota')
  const keys: Key[] = ['node', 'app', 'account_ref', 'provider']
  if (quota) keys.push('target_id')
  else keys.push('model', 'instance', 'kind', 'source')
  if (id === 'analysis.quota') keys.push('metric')
  if ((!quota || id === 'analysis.quota') && channels(props.channel)) keys.push('channel')
  return keys.filter((k) => Object.hasOwn(props, k))
}

function InputForm({
  keys,
  scope,
  quota,
  submit,
  cancel,
}: {
  keys: Key[]
  scope: Scope
  quota: boolean
  submit: (v: Scope) => void
  cancel: () => void
}) {
  const { nodes, actions } = useDashboard()
  const [error, setError] = useState('')
  const offset = scope.utc_offset_minutes
  function apply(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const form = new FormData(e.currentTarget)
    const get = (key: string) => String(form.get(key) ?? '').trim()
    const range = dateRange(get('start'), get('end'), Number(get('offset')))
    if (!range) return setError('请填写有效日期，结束日期需等于或晚于开始日期，起点不得早于 UTC 1970-01-01。')
    const next: Scope = { ...range }
    for (const k of keys) if (get(k)) next[k] = get(k)
    if (next.account_ref && !(next.node && next.app))
      return setError('指定账号引用时，请同时选择来源节点和应用。')
    submit(next)
  }
  return (
    <Modal title="筛选报表" detail="按固定时差划分日期，含首尾两天。标识与名称均精确匹配。" onClose={cancel}>
      <form onSubmit={apply}>
        <div className="modal-body">
          <div className="report-fields">
            <label className="field">
              开始日期
              <input type="date" required name="start" defaultValue={stamp(scope.from, offset, true)} />
            </label>
            <label className="field">
              结束日期
              <input type="date" required name="end" defaultValue={stamp(scope.to - day, offset, true)} />
            </label>
            <label className="field">
              固定时区
              <select name="offset" defaultValue={offset}>
                {Array.from({ length: 113 }, (_, i) => (i - 56) * 15).map((n) => (
                  <option key={n} value={n}>
                    {offsetLabel(n)}
                  </option>
                ))}
              </select>
            </label>
            {keys.map((k) => (
              <label className="field" key={k}>
                {quota && k === 'channel' ? '周期费用来源' : labels[k]}
                {k === 'kind' || k === 'channel' ? (
                  <select name={k} defaultValue={String(scope[k] ?? '')}>
                    {k === 'kind' ? (
                      <>
                        <option value="">明细和日汇总</option>
                        <option value="detail">仅请求明细</option>
                        <option value="daily">仅日汇总</option>
                      </>
                    ) : (
                      <>
                        <option value="">本地会话与导入</option>
                        <option value="gateway">网关计量</option>
                      </>
                    )}
                  </select>
                ) : (
                  <input
                    name={k}
                    defaultValue={String(scope[k] ?? '')}
                    maxLength={256}
                    list={['app', 'node', 'source'].includes(k) ? 'report-' + k : undefined}
                    placeholder={k === 'node' ? '节点 ID' : k === 'account_ref' ? '需节点和应用' : '全部'}
                  />
                )}
              </label>
            ))}
            <datalist id="report-app">
              {applicationIds(actions).map((app) => (
                <option key={app} value={app}>
                  {appName(app)}
                </option>
              ))}
            </datalist>
            {keys.includes('source') && (
              <datalist id="report-source">
                {Object.entries(sourceLabels).map(([id, label]) => (
                  <option key={id} value={id}>{label}</option>
                ))}
              </datalist>
            )}
            <datalist id="report-node">
              {nodes.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.name}
                </option>
              ))}
            </datalist>
          </div>
          {keys.includes('source') && <small>精确匹配去重后的计量来源。压缩的会话日汇总仅保留 retained_sessions。</small>}
          {keys.includes('instance') && <small>{instanceHint}</small>}
          {error && <Notice>{error}</Notice>}
        </div>
        <footer>
          <button className="btn" type="button" onClick={() => submit({ ...lastMonth() })}>
            重置为近 30 天
          </button>
          <button className="btn primary">应用筛选</button>
        </footer>
      </form>
    </Modal>
  )
}

export function Filters({
  query,
  scope,
  update,
}: {
  query: QueryName
  scope: Scope
  update: (value: Scope) => void
}) {
  const [editing, setEditing] = useState(false)
  const { actions, snapshot } = useDashboard()
  const keys = available(query, findAction(actions, query)?.capability.input_schema?.properties ?? {})
  const offset = scope.utc_offset_minutes
  const quota = query.includes('quota')
  return (
    <>
      <button className="btn" onClick={() => setEditing(true)}>
        <Filter size={15} />
        筛选报表
      </button>
      <div className="report-terms">
        <span>
          {stamp(scope.from, offset, true)} 至 {stamp(scope.to - day, offset, true)} · {offsetLabel(offset)}
        </span>
        {keys.map((k) => {
          const v = String(scope[k] ?? (k === 'channel' ? 'sessions' : ''))
          if (!v) return null
          return (
            <span key={k}>
              {quota && k === 'channel' ? '周期费用来源' : labels[k]} ·{' '}
              {k === 'kind' || k === 'channel' ? names[v] : k === 'app' ? appName(v) : k === 'instance' ? instanceLabel(v) : v}
            </span>
          )
        })}
      </div>
      {scope.channel === 'gateway' && <small>{gatewayNote(snapshot.node.role)}</small>}
      {editing && (
        <InputForm
          keys={keys}
          scope={scope}
          quota={quota}
          cancel={() => setEditing(false)}
          submit={(v) => {
            setEditing(false)
            update(v)
          }}
        />
      )}
    </>
  )
}

export function QueryInfo({ name, input }: { name: QueryName; input: Fields }) {
  return (
    <details className="report-query">
      <summary>查询条件 · {name}</summary>
      <code>agentdrome invoke {name} --input -</code>
      <pre>{JSON.stringify(input, null, 2)}</pre>
      <small>在当前目标节点用上述命令读取同一份 JSON。时间戳以秒为单位，含起点、不含终点。</small>
    </details>
  )
}
