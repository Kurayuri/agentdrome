import { supportsAccount } from './native/login'
import { useState } from 'react'
import { Plus } from 'lucide-react'
import type { Account } from './Accounts'
import { instanceCommand } from './native/commands'
import { appName, findAction, type Action, type Fields } from './contracts'
import { useDashboard, useReadEach } from './dashboard'
import { Empty, Notice, Panel, Pending, Table, time, translate } from './ui'

type Instance = {
  id: string
  name: string
  account_id: string
  command: string
  project?: string
  status: string
  args: string[]
}

type Candidate = {
  account_id: string
  name: string
  eligible: boolean
  verified: boolean
  status: string
  last_success_at?: number
  remaining_percent?: number
}
type Suggestion = {
  message: string
  candidates: Candidate[]
  recommended_account_id?: string
  automatic: boolean
  network: boolean
  scope: string
}

function Profiles({ app, people }: { app: string; people: Account[] }) {
  const { actions, launch } = useDashboard()
  const [query] = useReadEach<{ instances: Instance[] }>('instance.list', 'default', app)
  const rows = query?.data?.instances ?? []
  const save = findAction(actions, 'instance.save', app)
  const remove = findAction(actions, 'instance.remove', app)
  const accounts = people.filter((a) => a.app === app && a.kind === 'native' && a.custody === 'local')
  function edit(input?: Instance) {
    if (!save) return
    launch({
      action: save,
      input,
      title: (input ? '编辑' : '添加') + appName(app) + ' 受管实例',
      options: { account_id: accounts.map((a) => ({ label: a.name + ' · ' + a.id, value: a.id })) },
    })
  }
  return (
    <>
      <div className="toolbar px-5 pb-3">
        <small>复制命令到本机终端启动。实例只在显式指定时生效，同账号使用同一配置目录。</small>
        {save && (
          <button className="btn small" onClick={() => edit()} disabled={!accounts.length}>
            <Plus />
            添加实例
          </button>
        )}
      </div>
      {!accounts.length && <p className="panel-note">添加本机原生账号后，可为不同项目分别配置启动参数。</p>}
      {query?.error && <Notice>{query.error.message}</Notice>}
      {query?.isPending && <Pending />}
      {query?.data && !rows.length && <Empty title="暂无受管实例" />}
      {!!rows.length && (
        <Table columns={['实例与账号', '项目与参数', '本机启动命令', '操作']}>
          {rows.map((p) => (
            <tr key={p.id}>
              <td>
                <span className="stack">
                  <strong>{p.name}</strong>
                  <small>{accounts.find((a) => a.id === p.account_id)?.name || p.account_id}</small>
                </span>
              </td>
              <td>
                <span className="stack">
                  {p.project || '启动终端当前目录'}
                  <small>{p.args.join(' ') || '使用客户端默认参数'}</small>
                </span>
              </td>
              <td>
                {p.status === 'configured' && instanceCommand(p.command, app, p.id) ? (
                  <code className="break-all select-all">{p.command}</code>
                ) : p.status === 'configured' ? (
                  '启动命令与受管实例不一致'
                ) : (
                  translate(p.status)
                )}
              </td>
              <td>
                {save && (
                  <button className="link mr-2" disabled={!accounts.length} onClick={() => edit(p)}>
                    编辑实例
                  </button>
                )}
                {remove && (
                  <button
                    className="link danger"
                    onClick={() =>
                      launch({
                        action: remove,
                        fixed: true,
                        title: '删除实例 ' + p.name,
                        input: { id: p.id },
                      })
                    }
                  >
                    删除实例
                  </button>
                )}
              </td>
            </tr>
          ))}
        </Table>
      )}
    </>
  )
}

function Batch({ action, people }: { action: Action; people: Account[] }) {
  const { launch } = useDashboard()
  const [selected, setSelected] = useState<string[]>([])
  if (!people.length) return <Empty title="当前筛选下没有可检查的账号" />
  return (
    <div className="grid gap-3 px-5 pb-4">
      <fieldset className="check-group">
        <legend>从筛选结果选择账号，最多 32 个</legend>
        {people.map((a) => (
          <label key={a.id} className="check-field">
            <input
              type="checkbox"
              checked={selected.includes(a.id)}
              disabled={!selected.includes(a.id) && selected.length >= 32}
              onChange={(e) =>
                setSelected(e.target.checked ? [...selected, a.id] : selected.filter((id) => id !== a.id))
              }
            />
            {a.name} · {translate(a.kind)}
          </label>
        ))}
      </fieldset>
      <div className="flex flex-wrap items-center gap-3">
        <button className="link" onClick={() => setSelected(people.slice(0, 32).map((a) => a.id))}>
          {people.length > 32 ? '选中前 32 个' : '全选'}
        </button>
        <button className="link" onClick={() => setSelected([])}>
          清空选择
        </button>
        <button
          className="btn small"
          disabled={!selected.length}
          onClick={() => launch({ action, fixed: true, input: { ids: selected } })}
        >
          检查已选 {selected.length} 个
        </button>
      </div>
      <small>API 账号仅检查密钥登记状态，原生账号核对对应的本机登录。检查不会请求模型或刷新配额。</small>
    </div>
  )
}

function Advice({ action, people }: { action: Action; people: Account[] }) {
  const {
    api,
    launch,
    actions,
    snapshot: { node },
  } = useDashboard()
  const [data, setData] = useState<Suggestion>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const login = findAction(actions, 'account.login', action.app)
  const manual = action.plugin === 'account-manual'
  const native = people.filter((p) => p.kind === 'native' && p.custody === 'local')
  async function load(form: HTMLFormElement) {
    if (busy || !native.length || native.length > 128) return
    setError('')
    setData(undefined)
    setBusy(true)
    try {
      const fields = new FormData(form)
      const input: Fields = { ids: native.map((a) => a.id) }
      if (fields.has('min_remaining')) input.min_remaining = Number(fields.get('min_remaining'))
      if (fields.has('max_age_seconds')) input.max_age_seconds = Number(fields.get('max_age_seconds'))
      const result = await api.read<Suggestion>(node.id, action, input, AbortSignal.timeout(45000))
      if (
        result.automatic !== false ||
        result.network !== false ||
        result.scope !== 'advice' ||
        !Array.isArray(result.candidates) ||
        result.candidates.some((row) => !native.some((a) => a.id === row.account_id))
      )
        throw new Error('无法核对建议的应用或账号范围。')
      setData(result)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : '读取建议失败，请检查插件状态。')
    } finally {
      setBusy(false)
    }
  }
  return (
    <>
      <form
        className="flex flex-wrap items-end gap-3 px-5 pb-4"
        onChange={() => setData(undefined)}
        onSubmit={(e) => {
          e.preventDefault()
          void load(e.currentTarget)
        }}
      >
        <span className="stack">
          <strong>{action.capability.title}</strong>
          <small>
            {action.plugin} · <a href="#plugins">按应用绑定策略</a>
          </small>
        </span>
        {action.plugin === 'account-threshold' && (
          <label className="field">
            最低剩余百分比
            <input
              required
              name="min_remaining"
              type="number"
              step="any"
              min={0}
              max={100}
              defaultValue={20}
              disabled={busy}
            />
          </label>
        )}
        {!manual && (
          <label className="field">
            样本时效（秒）
            <input
              required
              name="max_age_seconds"
              type="number"
              min={60}
              max={86400}
              defaultValue={3600}
              disabled={busy}
            />
          </label>
        )}
        <button
          className="btn small"
          disabled={busy || !node.online || !native.length || native.length > 128}
        >
          {busy ? '读取中' : manual ? '查看手选账号' : '读取本机建议'}
        </button>
      </form>
      {!native.length && <Empty title="当前筛选下没有本机原生账号" />}
      {native.length > 128 && <Notice>请使用上方的筛选条件，选择不超过 128 个账号。</Notice>}
      {error && <Notice>{error}</Notice>}
      <p className="panel-note">
        {data?.message}{' '}
        建议不会变更登录、下次启动或运行中的任务。请通过实例命令选择一次启动，或在供应商列表单独预览启用操作。
      </p>
      {!!data?.candidates.length && (
        <Table columns={['账号', '建议依据', '最低剩余', '上次成功', '操作']}>
          {data.candidates.map((row) => (
            <tr key={row.account_id}>
              <td>
                <span className="stack">
                  <strong>{row.name}</strong>
                  {row.verified && row.eligible && row.account_id === data.recommended_account_id && (
                    <small>建议优先考虑</small>
                  )}
                </span>
              </td>
              <td>{translate(row.status)}</td>
              <td>{row.remaining_percent == null ? '—' : row.remaining_percent.toFixed(1) + '%'}</td>
              <td>{time(row.last_success_at)}</td>
              <td>
                {login && supportsAccount(login) && (
                  <button
                    className="link"
                    onClick={() =>
                      launch({ action: login, fixed: true, input: { account_id: row.account_id } })
                    }
                  >
                    登录指引
                  </button>
                )}
              </td>
            </tr>
          ))}
        </Table>
      )}
    </>
  )
}

export function AccountTools({ people, visible }: { people: Account[]; visible: Account[] }) {
  const { actions, conflicts, openManagement } = useDashboard()
  const [view, setView] = useState('')
  const [selected, select] = useState('')
  const apps = [
    ...new Set(
      [...actions, ...conflicts.flat()]
        .filter(
          (a) =>
            a.instance === 'default' &&
            ['instance.list', 'account.check', 'account.suggest'].includes(a.capability.id),
        )
        .map((a) => a.app),
    ),
  ]
  if (!apps.length) return null
  const app = apps.includes(selected) ? selected : apps[0]
  const check = findAction(actions, 'account.check', app)
  const advice = findAction(actions, 'account.suggest', app)
  const conflict = conflicts.some((group) =>
    group.some((a) => a.app === app && a.capability.id === 'account.suggest'),
  )
  const members = visible.filter((p) => p.app === app)
  const selectionKey = JSON.stringify(members.map((p) => [p.id, p.revision]))
  const tabs = [
    {
      label: '受管实例',
      show: findAction(actions, 'instance.list', app),
      body: openManagement ? (
        <div className="toolbar px-5 pb-3">
          {app === 'codex' &&
            <button className="btn small" onClick={() => openManagement('instances')}>管理受管实例</button>}
          <button className="btn small" onClick={() => openManagement('handoff')}>管理 v1 启动定义</button>
        </div>
      ) : <Profiles app={app} people={people} />,
    },
    {
      label: '批量检查',
      show: check,
      body: check && <Batch key={selectionKey} action={check} people={members} />,
    },
    {
      label: '选择建议',
      show: advice || conflict,
      body: advice ? (
        <Advice key={advice.plugin + selectionKey} action={advice} people={members} />
      ) : (
        <Notice>
          启用了多个建议插件。请先在<a href="#plugins">插件与绑定</a>为此应用选择一个策略。
        </Notice>
      ),
    },
  ].filter((t) => t.show)
  const current = tabs.find((t) => t.label === view)
  return (
    <Panel
      title="账号与实例"
      extra={
        <div className="flex max-w-full flex-wrap items-center gap-2">
          <select aria-label="受管应用" value={app} onChange={(e) => select(e.target.value)}>
            {apps.map((a) => (
              <option key={a} value={a}>
                {appName(a)}
              </option>
            ))}
          </select>
          {tabs.map(({ label }) => (
            <button
              key={label}
              className={view === label ? 'btn primary small' : 'btn small'}
              aria-expanded={view === label}
              onClick={() => setView(label === view ? '' : label)}
            >
              {label}
            </button>
          ))}
        </div>
      }
    >
      {current && (
        <div key={app}>
          {app === 'agy' && (
            <p className="panel-note">
              AGY 可能共享系统钥匙串。独立目录不能证明登录身份，当前不提供全局切换。
            </p>
          )}
          {current.body}
        </div>
      )}
    </Panel>
  )
}
