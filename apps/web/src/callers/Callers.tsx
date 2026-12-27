import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import type { Provider } from '../Accounts'
import { appName, type Action, type Fields } from '../contracts'
import { useDashboard } from '../dashboard'
import { DataState, Panel, Table, number, time } from '../ui'
import { callerAction, eligible, pinned, type Caller } from './policy'

const plans: Record<string, string> = {
  fixed: '固定',
  ordered: '顺序',
  weighted: '加权',
  other: '其他',
}
const decisions: Record<string, string> = {
  reserved: '已预扣一次',
  provider: '供应商或版本不符',
  model: '未授权模型',
  stale: '版本过期',
  revoked: '已撤销授权',
  missing: '无此调用方',
  clock: '时钟回退',
  concurrency: '并发已满',
  budget: '今日次数已用完',
}
const outcomes: Record<string, string> = {
  denied: '未放行',
  pending: '进行中',
  unknown: '结果未知',
  success: '成功',
  rejected: '上游拒绝',
  failed: '失败',
  cancelled: '已取消',
}
type Entry = {
  attempt: string
  at: number
  revision: number
  provider_id: string
  provider_revision: number
  model: string
  policy: string
  reason: string
  outcome: string
}
const label = (values: Record<string, string>, key: string) =>
  Object.hasOwn(values, key) ? values[key] : '未知'

function useLocalRead<T>(action: Action, input: Fields) {
  const { local, api } = useDashboard()
  const query = useQuery({
    queryKey: ['read', local.id, action.plugin, action.capability.id, action.app, action.instance, input],
    queryFn: ({ signal }) => api.read<T>(local.id, action, input, signal),
  })
  return { ...query, supported: true }
}

function Audit({ action, caller }: { action: Action; caller: string }) {
  const history = useLocalRead<{ entries: Entry[] }>(action, { caller, limit: 25 })
  return (
    <section aria-label="路由记录">
      <div className="panel-head">
        <strong className="wrap-anywhere">{caller} · 最近 25 次路由尝试</strong>
        <button className="btn small" disabled={history.isFetching} onClick={() => void history.refetch()}>
          刷新记录
        </button>
      </div>
      <DataState query={history} empty={history.data?.entries.length === 0 ? '暂无路由记录' : undefined}>
        <Table columns={['本机时间', '供应商与模型', '策略与决策', '结果']}>
          {history.data?.entries.map((row) => (
            <tr key={row.attempt}>
              <td className="wrap">
                <span className="stack">
                  {time(row.at)}
                  <small>授权 v{row.revision}</small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {row.model}
                  <small>
                    {row.provider_id} · v{row.provider_revision}
                  </small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {label(plans, row.policy)}
                  <small>{label(decisions, row.reason)}</small>
                </span>
              </td>
              <td className="wrap">{label(outcomes, row.outcome)}</td>
            </tr>
          ))}
        </Table>
      </DataState>
    </section>
  )
}

function Directory({ list, items }: { list: Action; items: Provider[] }) {
  const { launch, actions } = useDashboard()
  const { app } = list
  const data = useLocalRead<{ callers: Caller[] }>(list, {})
  const save = callerAction(actions, app, 'save')
  const revoke = callerAction(actions, app, 'revoke')
  const audit = callerAction(actions, app, 'audit')
  const [selected, setSelected] = useState('')
  return (
    <>
      <div className="flex flex-wrap gap-2 px-5 pb-3">
        {save && (
          <button className="btn primary small" onClick={() => launch({ action: save, title: '新建调用方' })}>
            新建调用方
          </button>
        )}
        <button className="btn small" disabled={data.isFetching} onClick={() => void data.refetch()}>
          刷新调用方
        </button>
      </div>
      <DataState query={data} empty={!data.data?.callers.length ? '该应用尚无调用方' : undefined}>
        <Table columns={['调用方', '允许的供应商与模型', 'UTC 今日尝试', '并发', '操作']}>
          {data.data?.callers.map((c) => (
            <tr key={c.caller}>
              <td className="wrap">
                <span className="stack">
                  <strong>{c.caller}</strong>
                  <small>
                    v{c.revision} · {c.enabled ? '已授权' : '已撤销'}
                  </small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {c.providers.map((pin) => {
                    const current = items.find((p) => pinned(p, pin))
                    return (
                      <span key={pin.id}>
                        {current?.name ?? pin.id} · v{pin.revision}
                        {!current && '（版本不可用）'}
                      </span>
                    )
                  })}
                  <small>{c.models.join('、')}</small>
                </span>
              </td>
              <td className="wrap">
                <span className="stack">
                  {number(c.used)} / {number(c.daily_budget)}
                  <small>
                    {c.clock_skew
                      ? '时钟回退，已暂停'
                      : c.remaining
                        ? '剩余 ' + number(c.remaining) + ' 次'
                        : '今日次数已用完'}
                  </small>
                </span>
              </td>
              <td>
                {number(c.active)} / {number(c.concurrency)}
              </td>
              <td>
                <div className="flex flex-wrap gap-2">
                  {save && (
                    <button
                      className="link"
                      onClick={() =>
                        launch({ action: save, title: c.enabled ? '编辑调用方' : '重新授权调用方', input: c })
                      }
                    >
                      {c.enabled ? '编辑' : '重新授权'}
                    </button>
                  )}
                  {c.enabled && revoke && (
                    <button
                      className="link danger"
                      onClick={() =>
                        launch({
                          action: revoke,
                          fixed: true,
                          input: { caller: c.caller, revision: c.revision },
                        })
                      }
                    >
                      撤销
                    </button>
                  )}
                  {audit && (
                    <button
                      className="link"
                      aria-expanded={selected === c.caller}
                      onClick={() => setSelected(selected === c.caller ? '' : c.caller)}
                    >
                      {selected === c.caller ? '收起记录' : '路由记录'}
                    </button>
                  )}
                </div>
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      {selected && audit && <Audit key={selected} action={audit} caller={selected} />}
    </>
  )
}

export function Callers({ items, expanded = false }: { items: Provider[]; expanded?: boolean }) {
  const { local, snapshot, actions } = useDashboard()
  const [open, setOpen] = useState(expanded)
  const [app, setApp] = useState('codex')
  if (local.id !== snapshot.node.id || !local.online || !snapshot.node.online) return null
  const available = ['codex', 'agy']
    .map((id) => callerAction(actions, id, 'list'))
    .filter((a): a is Action => !!a)
  const current = available.find((a) => a.app === app) ?? available[0]
  if (!current) return null
  return (
    <Panel
      title="本机代理调用方"
      label="本机代理调用方"
      extra={
        <button className="btn small" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? '收起调用方' : '查看调用方'}
        </button>
      }
    >
      {open && (
        <>
          <p className="panel-note">
            仅限制指定调用方的本机代理命令。每天 UTC
            零点重置，切换上游另计一次。实际费用取决于上游，控制台不签发代理凭证。
          </p>
          <label className="field px-5 pb-3">
            代理应用
            <select value={current.app} onChange={(event) => setApp(event.target.value)}>
              {available.map((a) => (
                <option key={a.app} value={a.app}>
                  {appName(a.app)}
                </option>
              ))}
            </select>
          </label>
          <Directory key={current.app} list={current} items={eligible(items, current.app)} />
        </>
      )}
    </Panel>
  )
}
