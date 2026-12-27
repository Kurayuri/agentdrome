import { useState } from 'react'
import type { Account, Provider } from './Accounts'
import { nativeApps, protocols } from './native/catalog'
import { appName, findAction, type Fields } from './contracts'
import { useDashboard, useRead, useReadEach } from './dashboard'
import { LocalProxy, availableProxy } from './LocalProxy'
import { ModelDirectory } from './ModelDirectory'
import { ProviderTransfer } from './ProviderTransfer'
import { DataState, Notice, Panel, Table, time, translate } from './ui'

export type Directory = { items: Provider[]; people: Account[] }
type Tools = Directory & { add?: (input: Fields) => void }
type Preset = Pick<Provider, 'app' | 'name' | 'protocol' | 'base_url'>
type Binding = { provider_id: string; revision: number } | null
type Selection = {
  active: Binding
  unreadable: number
  backups: {
    id: string
    at: number
    scope: string
    selection_matches: boolean
    selection: { before: Binding; after: Binding }
  }[]
}

function Reuse({ people, items, add }: Tools) {
  const { actions, launch } = useDashboard()
  const templates = useRead<{ presets: Preset[] }>('provider.presets')
  const copy = findAction(actions, 'provider.copy')
  const [source, setSource] = useState('')
  const original = items.find((p) => p.id === source && !p.assigned)
  const schema = findAction(actions, 'provider.save')?.capability.input_schema ?? {}
  function compatible(protocol: string, account: Account, copying = false) {
    const allowed = protocols(schema, account)
    if (allowed.includes(protocol)) return true
    const target = nativeApps(schema).find((r) => r.app === account.app)
    return copying && protocol !== 'native' && target?.direct && allowed.includes(target.direct) &&
      !target.proxy_only.includes(protocol)
  }
  return (
    <>
      {add && templates.supported && (
        <DataState query={templates}>
          <div className="flex flex-wrap items-center gap-2 px-5 pb-3">
            {templates.data?.presets.map((p) => {
              const account = people.find((a) => a.app === p.app && compatible(p.protocol, a))
              return (
                <button key={p.name} className="btn small" disabled={!account}
                  title={account ? '从预设添加供应商' : '请先添加对应类型的账号'}
                  onClick={() => add({ ...p, account_id: account?.id })}>
                  {p.name}
                </button>
              )
            })}
          </div>
          <p className="panel-note">预设仅填写表单。请核对账号、地址并填写模型。灰色预设需要先添加对应类型的账号。</p>
        </DataState>
      )}
      {copy && (
        <div className="grid gap-3 px-5 pb-4">
          <label className="field">
            复用已有配置
            <select value={original?.id ?? ''} onChange={(e) => setSource(e.target.value)}>
              <option value="">选择本机维护的供应商</option>
              {items.filter((p) => !p.assigned).map((p) => (
                <option key={p.id} value={p.id}>{appName(p.app)} · {p.name} · {p.model}</option>
              ))}
            </select>
          </label>
          {original && (
            <form key={original.id + original.revision} className="grid gap-3 md:grid-cols-2"
              onSubmit={(e) => {
                e.preventDefault()
                const input = Object.fromEntries(new FormData(e.currentTarget).entries())
                launch({ action: copy, fixed: true, input: { ...input, id: original.id } })
              }}>
              <label className="field">
                目标应用与账号
                <select name="account_id" required defaultValue="">
                  <option value="">选择同类型账号</option>
                  {people.filter((a) => compatible(original.protocol, a, true)).map((a) => (
                    <option key={a.id} value={a.id}>
                      {appName(a.app)} · {a.name} · {translate(a.custody)}
                    </option>
                  ))}
                </select>
              </label>
              <label className="field">
                名称<input name="name" required maxLength={256} defaultValue={original.name} />
              </label>
              <label className="field">
                模型<input name="model" required maxLength={256} defaultValue={original.model} />
              </label>
              {original.protocol !== 'native' && (
                <label className="field">
                  目标接口地址<input required name="base_url" type="url" defaultValue={original.base_url} />
                </label>
              )}
              <div><button className="btn small">复用为新供应商</button></div>
              <small>协议由目标应用决定。请核对模型和地址。密钥与余额设置不会复制。</small>
            </form>
          )}
        </div>
      )}
    </>
  )
}

function Recovery({ items }: { items: Provider[] }) {
  const { actions, launch } = useDashboard()
  const history = useRead<{ backups: { provider: Provider; at: number; reason: string }[] }>('provider.history')
  const selections = useReadEach<Selection>('provider.selection', 'default')
  const revert = findAction(actions, 'provider.revert')
  function bindingLabel(value: Binding) {
    if (!value) return '未指定'
    const p = items.find((item) => item.id === value.provider_id)
    return (p?.name || value.provider_id) + ' · v' + value.revision
  }
  return (
    <>
      {history.supported && (
        <>
          <p className="panel-note">最近 50 个供应商版本。恢复会创建新版本，保留当前密钥。请在恢复后重新启用供应商。</p>
          <DataState query={history} empty={!history.data?.backups.length ? '暂无供应商历史' : ''}>
            <Table columns={['备份时间', '供应商', '模型', '操作']}>
              {history.data?.backups.map(({ provider: p, at, reason }) => (
                <tr key={p.id + ':' + p.revision}>
                  <td>{time(at)} {reason === 'remove' && <small>删除前</small>}</td>
                  <td>{appName(p.app)} · {p.name} · v{p.revision}</td>
                  <td>{p.model}</td>
                  <td>{revert && (
                    <button className="link" onClick={() => launch({ action: revert, fixed: true,
                      input: { id: p.id, revision: p.revision } })}>恢复版本</button>
                  )}</td>
                </tr>
              ))}
            </Table>
          </DataState>
        </>
      )}
      {selections.map(({ action, data, error }) => {
        const rollback = findAction(actions, 'provider.rollback', action.app)
        return (
          <div key={action.app}>
            <p className="panel-note">
              <strong>{appName(action.app)} 受管选择</strong> · {data ? bindingLabel(data.active) : '—'}
              {!!data?.unreadable && ' · 无法读取的备份 ' + data.unreadable + ' 份'}
            </p>
            {error && <Notice>{error.message}</Notice>}
            {!!data?.backups.length && (
              <Table columns={['备份时间', '影响范围', '变更前', '变更后', '操作']}>
                {data.backups.map((b) => (
                  <tr key={b.id}>
                    <td>{time(b.at)}</td>
                    <td>{translate(b.scope)}</td>
                    <td>{bindingLabel(b.selection.before)}</td>
                    <td>{bindingLabel(b.selection.after)}</td>
                    <td>{rollback && (b.selection_matches ? (
                      <button className="link" onClick={() => launch({ action: rollback, fixed: true,
                        input: { id: b.id } })}>回滚选择</button>
                    ) : <small>选择已变更</small>)}</td>
                  </tr>
                ))}
              </Table>
            )}
          </div>
        )
      })}
    </>
  )
}

export function ProviderTools(props: Tools) {
  const { actions, local, snapshot: { node } } = useDashboard()
  const [view, change] = useState('')
  const supported = (id: string) => actions.some((a) => a.capability.id === id)
  const tabs = [
    { label: '预设与复用', show: (props.add && supported('provider.presets')) || supported('provider.copy'), body: <Reuse {...props} /> },
    { label: '模型目录', show: supported('model.list'), body: <ModelDirectory {...props} /> },
    { label: '本机代理', show: availableProxy(actions, local?.id === node.id), body: <LocalProxy {...props} /> },
    { label: '导入导出', show: supported('provider.import') || supported('provider.export'), body: <ProviderTransfer items={props.items} /> },
    { label: '备份与恢复', show: supported('provider.history') || supported('provider.selection'), body: <Recovery items={props.items} /> },
  ].filter((tab) => tab.show)
  if (!tabs.length) return null
  const current = tabs.find((tab) => tab.label === view)
  return (
    <Panel title="供应商工具" extra={
      <div className="flex flex-wrap gap-2">
        {tabs.map(({ label }) => (
          <button className={current?.label === label ? 'btn primary small' : 'btn small'}
            key={label} aria-expanded={current?.label === label}
            onClick={() => change(view === label ? '' : label)}>{label}</button>
        ))}
      </div>
    }>
      {current?.body}
    </Panel>
  )
}
