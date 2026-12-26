import { useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { appName, type Action } from './contracts'
import { useDashboard } from './dashboard'
import { localLogin } from './DefaultLogin'
import { binding, targetName, type QuotaTarget } from './quota'
import { Badge, Table, translate } from './ui'

const batchSize = 16

function reference({ id, revision }: QuotaTarget) {
  return { id, revision }
}

const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i

// Only the live catalog can identify which login to repair. A missing or
// inconsistent managed reference must never become a default login.
function LoginGuide({ app, target }: { app: string; target: QuotaTarget }) {
  const dashboard = useDashboard()
  if (
    target.status !== 'auth_expired' ||
    target.available !== false ||
    target.kind !== 'native' ||
    target.capability !== 'quota.native' ||
    target.custody !== 'local' ||
    target.node !== dashboard.local.id ||
    target.app !== app ||
    !target.revision
  )
    return null
  const action = localLogin(dashboard, app)
  if (!action) return null
  const { id, account_ref: account, provider_ref: provider } = target
  const current = id === 'native:current' && account === undefined && provider === undefined
  const managed =
    typeof account === 'string' &&
    uuid.test(account) &&
    ((id === 'account:' + account && provider === undefined) ||
      (typeof provider === 'string' && uuid.test(provider) && id === 'provider:' + provider))
  if (!current && !managed) return null
  return (
    <button
      type="button"
      className="link"
      onClick={() =>
        dashboard.launch({ action, fixed: true, input: managed ? { account_id: account } : undefined })
      }
    >
      {current ? '默认登录指引' : '受管登录指引'}
    </button>
  )
}

// Remount when the host, implementation, or exact selectable references
// change. A selection can never silently follow a name to a new revision.
export function QuotaTargets({ app, targets }: { app: string; targets: QuotaTarget[] }) {
  const {
    actions,
    snapshot: { node },
  } = useDashboard()
  const action = (id: string) =>
    actions.find(
      (item) =>
        item.app === app &&
        item.instance === 'default' &&
        item.capability.id === id &&
        item.capability.effect === 'refresh',
    )
  const refresh = action('telemetry.quota_refresh')
  const query = action('quota.query')
  const scope = JSON.stringify([
    node.id,
    app,
    refresh?.plugin,
    query?.plugin,
    targets.map(({ id, revision, available }) => [id, revision, available]),
  ])
  return <Group key={scope} app={app} targets={targets} refresh={refresh} query={query} />
}

function Group({
  app,
  targets,
  refresh,
  query,
}: {
  app: string
  targets: QuotaTarget[]
  refresh?: Action
  query?: Action
}) {
  const {
    launch,
    snapshot: { node },
  } = useDashboard()
  const [checked, setChecked] = useState<string[]>([])
  const selected = targets.filter((target) => target.available && checked.includes(target.id))
  function batch() {
    if (!refresh || !node.online || !selected.length || selected.length > batchSize) return
    launch({
      action: refresh,
      input: { targets: selected.map(reference) },
      fixed: true,
      title: '刷新并记录 ' + appName(app) + ' 配额 · ' + selected.length + ' 项',
    })
    setChecked([])
  }
  return (
    <section aria-label={appName(app) + ' 配额目标'} className="quota-group">
      <div className="quota-subhead">
        <strong>
          {appName(app)} · {targets.length} 项
        </strong>
        {refresh && (
          <button
            className="btn small"
            type="button"
            disabled={!selected.length || !node.online}
            onClick={batch}
          >
            <RefreshCw />
            刷新并入账（{selected.length}/{batchSize}）
          </button>
        )}
      </div>
      <Table columns={['目标 / 供应商', '账号 / 登录', '查询方式', '可用状态', '操作']}>
        {targets.map((target) => {
          const name = targetName(target)
          const active = checked.includes(target.id)
          const enabled = node.online && target.available && target.status === 'ready'
          return (
            <tr key={binding(node.id, app, target)}>
              <td className="wrap">
                <label className="quota-choice">
                  {refresh && (
                    <input
                      type="checkbox"
                      aria-label={'选择 ' + name}
                      checked={active}
                      disabled={!enabled || (!active && checked.length >= batchSize)}
                      onChange={() =>
                        setChecked((old) =>
                          active ? old.filter((id) => id !== target.id) : [...old, target.id],
                        )
                      }
                    />
                  )}
                  <strong>{name}</strong>
                </label>
                <details className="quota-refs">
                  <summary>目标标识</summary>
                  <small>ID · {target.id}</small>
                  <small>修订 · {target.revision}</small>
                  {target.provider_ref && <small>供应商 · {target.provider_ref}</small>}
                  {target.account_ref && <small>账号 · {target.account_ref}</small>}
                </details>
              </td>
              <td className="wrap">
                <span className="stack">
                  {target.id === 'native:current' && !target.pool_ref ? (
                    <small>当前登录，无法核实额度池</small>
                  ) : (
                    target.account_name || target.account_ref || '—'
                  )}
                  <small>
                    {translate(target.custody)}托管
                    {target.kind === 'native' && ' · ' + translate(target.login_status)}
                  </small>
                </span>
              </td>
              <td>
                <span className="stack">
                  {target.kind === 'balance' ? '第三方余额' : '原生订阅'}
                  <small>
                    {target.capability}
                    {target.plan && ' · ' + target.plan}
                  </small>
                </span>
              </td>
              <td>
                <div className="stack items-start">
                  <Badge status={target.status} />
                  <LoginGuide app={app} target={target} />
                </div>
              </td>
              <td>
                {query ? (
                  <button
                    className="link"
                    disabled={!enabled}
                    onClick={() =>
                      launch({
                        action: query,
                        input: reference(target),
                        fixed: true,
                        title: '仅查询 · ' + name,
                      })
                    }
                  >
                    仅查询
                  </button>
                ) : (
                  '—'
                )}
              </td>
            </tr>
          )
        })}
      </Table>
    </section>
  )
}
