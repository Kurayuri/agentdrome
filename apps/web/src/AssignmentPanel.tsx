import { useState } from 'react'
import { appName, findAction, type Action, type Fields, type Host } from './contracts'
import { useDashboard, useRead } from './dashboard'
import { TopologyView } from './custom-views/TopologyView'
import { Badge, DataState, Notice, Panel, Table, time, translate } from './ui'

type Grant = { id: string; expires_at?: number; status: 'active' | 'expiring' | 'expired' }
type Ownership = {
  account_id: string
  name: string
  app: string
  revision: number
  can_grant: boolean
  can_revoke: boolean
  providers: { id: string; name: string; model: string; revision: number }[]
  nodes: Grant[]
}
type Topology = { accounts: Ownership[]; expired: number; expiring: number; providers_available: boolean }
type Entry = {
  id: number
  at: number
  node: string
  account_id: string
  event: string
  expires_at?: number
  previous_expiry?: number
  revision: number
}

const toggle = (values: string[], id: string) =>
  values.includes(id) ? values.filter((v) => v !== id) : [...values, id]

function expiry(at?: number) {
  return at ? new Date(at * 1000).toLocaleString('zh-CN', { hour12: false }) : '长期'
}

function Selection({
  action,
  rows,
  nodes,
  mode,
}: {
  action: Action
  rows: Ownership[]
  nodes: Host[]
  mode: 'grant' | 'revoke'
}) {
  const { launch } = useDashboard()
  const [accounts, setAccounts] = useState<string[]>([])
  const [devices, setDevices] = useState<string[]>([])
  const [until, setUntil] = useState('')
  const [error, setError] = useState('')
  const grant = mode === 'grant'
  const options = rows.filter((row) => (grant ? row.can_grant : row.can_revoke))
  const selected = options.filter((row) => accounts.includes(row.account_id))
  const choices = grant
    ? nodes.map((n) => n.id)
    : [...new Set(selected.flatMap((row) => row.nodes.map((n) => n.id)))]
  const ids = selected.map((row) => row.account_id)
  const targets = choices.filter((id) => devices.includes(id))

  function preview() {
    if (!ids.length || !targets.length) return
    const input: Fields = { action: mode, ids, nodes: targets }
    if (grant && until) {
      const at = Math.floor(Date.parse(until) / 1000)
      if (!Number.isSafeInteger(at) || at * 1000 <= Date.now()) {
        setError('请选择将来的到期时间。')
        return
      }
      input.expires_at = at
    }
    setError('')
    launch({
      action,
      input,
      fixed: true,
      title: (grant ? '分配' : '撤回') + ' · ' + ids.length + ' 个账号与 ' + targets.length + ' 个节点',
    })
  }

  return (
    <div className="grid gap-3 px-5 pb-4">
      <fieldset className="check-group">
        <legend>账号与关联供应商</legend>
        {options.map((a) => (
          <label className="check-field" key={a.account_id}>
            <input
              type="checkbox"
              checked={ids.includes(a.account_id)}
              disabled={ids.length === 32 && !ids.includes(a.account_id)}
              onChange={() => setAccounts(toggle(ids, a.account_id))}
            />
            {appName(a.app)} · {a.name} · {a.providers.length} 个供应商
          </label>
        ))}
      </fieldset>
      <fieldset className="check-group">
        <legend>{grant ? '已配对的节点' : '选中账号已有的节点授权'}</legend>
        {!choices.length && <small>{grant ? '暂无已配对的节点' : '请先选择账号'}</small>}
        {choices.map((id) => {
          const node = nodes.find((n) => n.id === id)
          return (
            <label className="check-field" key={id}>
              <input
                type="checkbox"
                checked={targets.includes(id)}
                disabled={targets.length === 32 && !targets.includes(id)}
                onChange={() => setDevices(toggle(targets, id))}
              />
              {node?.name ?? id} · {node ? (node.online ? '在线' : '离线') : '未连接'}
            </label>
          )
        })}
      </fieldset>
      {grant && (
        <label className="field">
          到期时间（浏览器本地时间）
          <input
            type="datetime-local"
            value={until}
            onChange={(e) => {
              setUntil(e.target.value)
              setError('')
            }}
          />
          <small>留空时按长期授权预览，包括选择中原本设有到期时间的条目。</small>
        </label>
      )}
      <small>每个账号都会应用到每个选中节点，各最多 32 个。仅修改中心授权，离线设备不排队执行命令。</small>
      {error && <Notice>{error}</Notice>}
      <div>
        <button className="btn small" disabled={!ids.length || !targets.length} onClick={preview}>
          {grant ? '核对分配' : '核对撤权'}
        </button>
      </div>
    </div>
  )
}

function History({ rows, nodes }: { rows: Ownership[]; nodes: Host[] }) {
  const [cursors, setCursors] = useState<number[]>([])
  const page = cursors.at(-1)
  const history = useRead<{ entries: Entry[]; has_more: boolean }>('assignment.history', {
    limit: 20,
    ...(page ? { before: page } : {}),
  })
  const events = history.data?.entries ?? []
  const last = events.at(-1)?.id
  return (
    <>
      <DataState query={history} empty={!events.length ? '暂无节点授权变更' : ''}>
        <Table columns={['时间', '账号与版本', '节点', '变更', '到期时间']}>
          {events.map((event) => (
            <tr key={event.id}>
              <td>{time(event.at)}</td>
              <td>
                {rows.find((p) => p.account_id === event.account_id)?.name ?? event.account_id} · v
                {event.revision}
              </td>
              <td>{nodes.find((n) => n.id === event.node)?.name ?? event.node}</td>
              <td>{translate(event.event)}</td>
              <td>{event.event === 'revoke' ? '已撤销' : expiry(event.expires_at)}</td>
            </tr>
          ))}
        </Table>
      </DataState>
      <div className="pages">
        <button className="btn small" disabled={!page} onClick={() => setCursors(cursors.slice(0, -1))}>
          上一页
        </button>
        <button
          className="btn small"
          disabled={!history.data?.has_more || !last}
          onClick={() => last && setCursors([...cursors, last])}
        >
          下一页
        </button>
      </div>
    </>
  )
}

function Topology() {
  const { actions, nodes } = useDashboard()
  const query = useRead<Topology>('account.topology')
  const [view, setView] = useState<'grant' | 'revoke' | 'audit'>()
  const rows = query.data?.accounts ?? []
  const peers = nodes.filter((n) => n.role === 'node')
  const action = findAction(actions, 'account.assign')
  const grant = action && peers.length > 0 && rows.some((a) => a.can_grant)
  const revoke = action && rows.some((a) => a.can_revoke)
  const audit = findAction(actions, 'assignment.history')
  const controls = [
    { mode: 'grant', label: '批量分配', show: grant },
    { mode: 'revoke', label: '批量撤权', show: revoke },
    { mode: 'audit', label: '授权审计', show: audit },
  ] as const
  const active = controls.find((item) => item.mode === view && item.show)?.mode
  return (
    <Panel
      title="中心授权"
      extra={
        <div className="flex flex-wrap gap-2">
          <TopologyView data={query.isSuccess && query.isFetchedAfterMount && !query.isPaused ? query.data : null}
            updated={query.dataUpdatedAt} />
          {controls.map(
            ({ mode, label, show }) =>
              show && (
                <button
                  key={mode}
                  className={view === mode ? 'btn primary small' : 'btn small'}
                  aria-expanded={view === mode}
                  onClick={() => setView(active === mode ? undefined : mode)}
                >
                  {label}
                </button>
              ),
          )}
        </div>
      }
    >
      {query.data && (query.data.expired > 0 || query.data.expiring > 0) && (
        <Notice>
          已过期 {query.data.expired} 项，未来 7 天内到期 {query.data.expiring} 项。过期授权无法发起新请求。
        </Notice>
      )}
      {query.data && !query.data.providers_available && <Notice>供应商目录不可用。仍可撤销现有授权。</Notice>}
      {active === 'audit' && <History rows={rows} nodes={peers} />}
      {action && (active === 'grant' || active === 'revoke') && (
        <Selection key={active} action={action} rows={rows} nodes={peers} mode={active} />
      )}
      <DataState query={query} empty={!rows.length ? '请先添加中心托管的 API 账号' : ''}>
        <Table columns={['中心账号', '关联供应商与模型', '节点与授权期限']}>
          {rows.map((row) => (
            <tr key={row.account_id}>
              <td>
                <span className="stack">
                  <strong>{row.name}</strong>
                  <small>
                    {appName(row.app)} · v{row.revision}
                  </small>
                </span>
              </td>
              <td>
                {!row.providers.length && (
                  <small>{query.data?.providers_available ? '暂无供应商' : '未能读取'}</small>
                )}
                {row.providers.map((p) => (
                  <div key={p.id}>
                    {p.name} · {p.model}
                  </div>
                ))}
              </td>
              <td>
                {!row.nodes.length && <small>未授权</small>}
                {row.nodes.map((grant) => {
                  const node = peers.find((n) => n.id === grant.id)
                  return (
                    <div className="flex flex-wrap items-center gap-2" key={grant.id}>
                      {node?.name ?? grant.id}
                      <Badge status={node?.online ? 'online' : 'offline'} />
                      {grant.status === 'active' ? (
                        <small>{expiry(grant.expires_at)}</small>
                      ) : (
                        <strong>
                          {translate(grant.status)} · {expiry(grant.expires_at)}
                        </strong>
                      )}
                    </div>
                  )
                })}
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
    </Panel>
  )
}

export function AssignmentPanel() {
  const {
    actions,
    local,
    snapshot: { node },
  } = useDashboard()
  if (node.role !== 'hub' || local.id !== node.id || !findAction(actions, 'account.topology')) return null
  return <Topology key={node.id} />
}
