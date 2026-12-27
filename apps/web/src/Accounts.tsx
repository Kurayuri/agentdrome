import { useState } from 'react'
import { Pencil, Plus, Search, Trash2 } from 'lucide-react'
import { appName, findAction, type Fields } from './contracts'
import { useDashboard, useRead, useReadEach } from './dashboard'
import { AgentName, Badge, DataState, Empty, Panel, Table, translate } from './ui'
import { ProviderTools } from './ProviderTools'
import { AccountTools } from './AccountTools'
import { accountReferences, nativeApps, protocols } from './native/catalog'
import { DefaultLoginLink } from './DefaultLogin'
import { LocalCheck } from './native/LoginReview'
import { supportsAccount } from './native/login'
import { AssignmentPanel } from './AssignmentPanel'
import { Callers } from './callers/Callers'

export type Account = {
  id: string
  name: string
  app: string
  custody: string
  kind: string
  status: string
  nodes: string[]
  group?: string
  tags?: string[]
  revision?: number
  expiry?: Record<string, number>
}
export type Provider = {
  assigned: boolean
  custody: string
  id: string
  name: string
  app: string
  account_id: string
  protocol: string
  model: string
  base_url: string
  revision: number
}

function EntryButtons({ edit, remove }: { edit?: () => void; remove?: () => void }) {
  return (
    <>
      {edit && (
        <button className="icon-btn" onClick={edit} title="编辑" aria-label="编辑">
          <Pencil size={15} />
        </button>
      )}
      {remove && (
        <button className="icon-btn danger" onClick={remove} title="删除" aria-label="删除">
          <Trash2 size={15} />
        </button>
      )}
    </>
  )
}

export function Accounts() {
  const {
    actions,
    launch,
    openManagement,
    local,
    nodes,
    snapshot: { node },
  } = useDashboard()
  const accounts = useRead<{ accounts: Account[] }>('account.list')
  const providers = useRead<{ providers: Provider[] }>('provider.list')
  const native = useReadEach<{ status: string; source: string; mode?: string; warnings?: string[] }>('account.status', 'default')
  const people = accounts.data?.accounts ?? []
  const items = providers.data?.providers ?? []
  const [search, setSearch] = useState('')
  const [group, setGroup] = useState('')
  const [tag, setTag] = useState('')
  const groups = [...new Set(people.flatMap((a) => (a.group ? [a.group] : [])))]
  const tags = [...new Set(people.flatMap((a) => a.tags ?? []))]
  const matches = people.filter(
    (a) =>
      (!group || group === a.group) &&
      (!tag || a.tags?.includes(tag)) &&
      [a.name, a.id, appName(a.app), a.group ?? '', ...(a.tags ?? [])].some((v) =>
        v.toLowerCase().includes(search.trim().toLowerCase()),
      ),
  )
  const [query, setQuery] = useState('')
  const [order, setOrder] = useState('stored')
  const filtered = items.filter((p) =>
    [p.name, p.app, p.id, p.protocol, p.model, p.base_url, appName(p.app)].some((s) =>
      (s ?? '').toLowerCase().includes(query.trim().toLowerCase()),
    ),
  )
  if (order === 'revision') filtered.sort((a, b) => b.revision - a.revision)
  if (order === 'name' || order === 'model' || order === 'app')
    filtered.sort((a, b) => a[order].localeCompare(b[order], 'zh-CN'))
  const saveAccount = node.id === local.id && node.online ? findAction(actions, 'account.save') : undefined
  const missing = people.filter((a) => a.kind === 'api_key' && a.status === 'unavailable').length
  const importer = findAction(actions, 'migration.providers')
  const saveProvider = node.id === local.id && node.online ? findAction(actions, 'provider.save') : undefined
  const routes = saveProvider?.capability.input_schema ?? {}
  const removeAccount = findAction(actions, 'account.remove')
  const removeProvider = findAction(actions, 'provider.remove')

  function accountForm(input?: Fields) {
    if (!saveAccount) return
    const available = nodes.filter((n) => n.id !== node.id).map((n) => ({ label: n.name, value: n.id }))
    if (Array.isArray(input?.nodes))
      for (const id of input.nodes) {
        if (!available.some((n) => n.value === id)) available.push({ label: id + '（未连接）', value: id })
      }
    launch({
      action: saveAccount,
      title: !input
        ? '添加账号'
        : input.kind === 'api_key' && input.status === 'unavailable'
          ? '补录 API Key · ' + input.name
          : '编辑账号',
      input: input ?? { custody: 'local', kind: 'native' },
      options: {
        nodes: available,
      },
    })
  }
  function providerForm(input?: Fields) {
    if (!saveProvider) return
    launch({
      action: saveProvider,
      title: input?.id ? '编辑供应商' : '添加供应商',
      input,
      options: {
        account_id: accountReferences(people, input?.custody),
      },
    })
  }

  return (
    <>
      <Panel title="原生登录" extra={openManagement &&
        <button className="btn primary small" onClick={() => openManagement('login')}>管理官方登录</button>}>
        {!native.length && (
          <Empty title="未发现支持登录诊断的应用">
            <a href="#plugins">查看插件</a>
          </Empty>
        )}
        <div className="login-list">
          {native.map(({ action, data, isPending, error }) => {
            const login = findAction(actions, 'account.login', action.app)
            return (
              <div key={action.app} className="flex flex-wrap items-center gap-4">
                <AgentName
                  app={action.app}
                  detail={data && translate(data.mode && data.mode !== 'unknown' ? data.mode : data.source)}
                />
                <div className="ml-auto">
                  <Badge status={error ? 'unknown' : data?.status ?? (isPending ? 'pending' : 'unknown')} />
                  {data?.warnings?.includes('system_keyring_may_be_shared') && (
                    <small className="block">系统钥匙串可能共享</small>
                  )}
                </div>
                <div className="stack items-start">
                  <LocalCheck app={action.app} />
                  {login && (
                    <button className="link" onClick={() => launch({ action: login, fixed: true })}>
                      登录指引
                    </button>
                  )}
                  {!openManagement && action.app === 'codex' && <DefaultLoginLink />}
                </div>
              </div>
            )
          })}
        </div>
      </Panel>
      <Panel
        title="托管账号"
        extra={
          openManagement ? (
            <button className="btn primary small" onClick={() => openManagement('accounts')}>管理账号与分配</button>
          ) : saveAccount && (
            <button className="btn primary small" onClick={() => accountForm()}>
              <Plus />
              添加账号
            </button>
          )
        }
      >
        {missing > 0 && (
          <p className="panel-note">
            {missing} 个 API 账号待补录密钥。
            {openManagement ? '请在「账号与分配」逐个补录密钥，并核实关联路由和授权。' : saveAccount
              ? '在原账号上逐个补录，核对原有节点授权和到期时间。保存后请重新核实关联路由。'
              : '请在托管账号的本机控制台编辑原账号。'}
          </p>
        )}
        {!!people.length && (
          <div className="toolbar px-5 pb-3">
            <label className="filter">
              <Search size={15} />
              <input
                type="search"
                aria-label="查找账号"
                placeholder="账号、应用、分组或标签"
                value={search}
                maxLength={256}
                onChange={(e) => setSearch(e.target.value)}
              />
            </label>
            <div className="flex max-w-full flex-wrap gap-2">
              {(groups.length > 0 || group) && (
                <select aria-label="账号分组" value={group} onChange={(e) => setGroup(e.target.value)}>
                  <option value="">全部分组</option>
                  {group && !groups.includes(group) && <option>{group}</option>}
                  {groups.map((g) => (
                    <option key={g}>{g}</option>
                  ))}
                </select>
              )}
              {(tags.length > 0 || tag) && (
                <select aria-label="账号标签" value={tag} onChange={(e) => setTag(e.target.value)}>
                  <option value="">全部标签</option>
                  {tag && !tags.includes(tag) && <option>{tag}</option>}
                  {tags.map((t) => (
                    <option key={t}>{t}</option>
                  ))}
                </select>
              )}
            </div>
          </div>
        )}
        <DataState
          query={accounts}
          empty={!people.length ? '暂无托管账号' : !matches.length ? '无匹配账号' : ''}
        >
          <Table columns={['账号', '应用', '认证类型', '托管位置', '状态', '操作']}>
            {matches.map((account) => {
              const login = account.kind === 'native' && findAction(actions, 'account.login', account.app)
              const reauthorize = account.kind === 'api_key' && account.status === 'unavailable'
              return (
                <tr key={account.id}>
                  <td>
                    <span className="stack">
                      <strong>{account.name}</strong>
                      <small>{account.id}</small>
                      {account.group && <small>分组 · {account.group}</small>}
                      {!!account.tags?.length && <small>{account.tags.map((t) => '#' + t).join(' ')}</small>}
                    </span>
                  </td>
                  <td>{appName(account.app)}</td>
                  <td>{translate(account.kind)}</td>
                  <td>
                    <span className="stack">
                      {translate(account.custody)}
                      {account.custody === 'hub' && <small>{account.nodes.length} 条节点授权记录</small>}
                    </span>
                  </td>
                  <td>
                    {reauthorize ? (
                      <span className="badge wait">
                        <i />
                        待补录密钥
                      </span>
                    ) : (
                      <Badge status={account.status} />
                    )}
                  </td>
                  <td>
                    {account.kind === 'native' && account.custody === 'local' && (
                      <LocalCheck app={account.app} account={account} />
                    )}
                    {login && supportsAccount(login) && (
                      <button
                        className="link mr-2"
                        onClick={() =>
                          launch({ action: login, fixed: true, input: { account_id: account.id } })
                        }
                      >
                        登录指引
                      </button>
                    )}
                    {reauthorize && saveAccount && (
                      <button className="link mr-2" onClick={() => accountForm(account)}>
                        补录密钥
                      </button>
                    )}
                    <EntryButtons
                      edit={saveAccount && !reauthorize ? () => accountForm(account) : undefined}
                      remove={
                        removeAccount &&
                        (() =>
                          launch({
                            action: removeAccount,
                            title: '删除账号 ' + account.name,
                            fixed: true,
                            input: { id: account.id },
                          }))
                      }
                    />
                  </td>
                </tr>
              )
            })}
          </Table>
          {people.some((a) => a.kind === 'native') && (
            <p className="panel-note">
              {openManagement ? '请在「官方登录」核对目标设备和实际登录身份。' :
                '原生托管账号使用独立 CLI 配置。请按登录指引在目标节点确认登录，桌面端和守护进程仍使用原有账号。'}
              {people.some((a) => a.app === 'agy' && a.kind === 'native') &&
                'AGY 可能共享系统钥匙串，请核对客户端显示的实际账号。'}
            </p>
          )}
        </DataState>
      </Panel>
      <AccountTools key={node.id + '-profiles'} people={people} visible={matches} />
      <AssignmentPanel />
      <Panel
        title="供应商"
        extra={
          <div className="flex flex-wrap gap-2">
            {openManagement && (
              <button className="btn small" onClick={() => openManagement('providers')}>管理供应商与代理</button>
            )}
            {openManagement ? (
              <button className="btn small" onClick={() => openManagement('accounts')}>迁入 CC Switch 副本</button>
            ) : importer && (
              <button className="btn small" onClick={() => launch({ action: importer })}>
                导入供应商
              </button>
            )}
            {!openManagement && saveProvider && (
              <button className="btn small" disabled={!people.length} onClick={() => providerForm()}>
                <Plus />
                添加供应商
              </button>
            )}
          </div>
        }
      >
        {saveProvider && !people.length && (
          <p className="panel-note">请先添加对应应用的账号，再为其配置供应商。</p>
        )}
        {!!items.length && (
          <div className="toolbar px-5 pb-3">
            <label className="filter">
              <Search size={15} />
              <input
                type="search"
                aria-label="查找供应商"
                placeholder="名称、协议、模型或地址"
                value={query}
                maxLength={256}
                onChange={(e) => setQuery(e.target.value)}
              />
            </label>
            <select aria-label="供应商排序" value={order} onChange={(e) => setOrder(e.target.value)}>
              <option value="stored">原始顺序</option>
              <option value="name">按名称</option>
              <option value="model">按模型</option>
              <option value="app">按应用</option>
              <option value="revision">版本从高到低</option>
            </select>
          </div>
        )}
        <DataState
          query={providers}
          empty={!items.length ? '暂无供应商' : !filtered.length ? '无匹配供应商' : ''}
        >
          <Table columns={['供应商', '应用', '关联账号', '模型', '操作']}>
            {filtered.map((item) => {
              const account = people.find((a) => a.id === item.account_id)
              const activate = actions.find((a) => a.app === item.app && a.instance === 'default' &&
                a.capability.id === 'provider.activate' && a.capability.effect === 'write')
              const profile = nativeApps(routes).find((r) => r.app === item.app)
              const proxyOnly = profile?.proxy_only.includes(item.protocol)
              const blocked = item.assigned
                ? nodes.some((n) => n.role === 'hub' && n.online)
                  ? ''
                  : '中心离线'
                : item.custody === 'hub'
                  ? '请在授权节点启用'
                  : !account
                    ? '关联账号不可用'
                    : account.kind === 'api_key' && account.status !== 'ready'
                      ? '请先补录密钥'
                      : proxyOnly
                        ? '仅本机代理'
                        : activate && (account.app !== item.app || !protocols(routes, account).includes(item.protocol))
                          ? '账号或协议不兼容'
                          : ''
              return (
                <tr key={item.id}>
                  <td>
                    <span className="stack">
                      <strong>{item.name}</strong>
                      <small>
                        {item.protocol} · {item.base_url}
                      </small>
                    </span>
                  </td>
                  <td>{appName(item.app)}</td>
                  <td>{item.assigned ? '中心托管' : account?.name || item.account_id}</td>
                  <td>{item.model || '—'}</td>
                  <td>
                    {!activate || blocked ? (
                      <small className="mr-2">{blocked || '缺少应用插件'}</small>
                    ) : (
                      <button
                        className="link mr-2"
                        onClick={() =>
                          launch({
                            action: activate,
                            title: '启用 ' + item.name,
                            input: { provider_id: item.id },
                            accountRef: item.account_id,
                            fixed: true,
                          })
                        }
                      >
                        启用
                      </button>
                    )}
                    {item.assigned ? (
                      <small>中心分配</small>
                    ) : (
                      <EntryButtons
                        edit={saveProvider && (() => providerForm(item))}
                        remove={
                          removeProvider &&
                          (() =>
                            launch({
                              action: removeProvider,
                              title: '删除供应商 ' + item.name,
                              fixed: true,
                              input: { id: item.id },
                            }))
                        }
                      />
                    )}
                  </td>
                </tr>
              )
            })}
          </Table>
        </DataState>
      </Panel>
      <ProviderTools key={node.id} people={people} items={items} add={saveProvider && providerForm} />
      <Callers items={items} />
    </>
  )
}
