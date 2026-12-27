import { useId, useState } from 'react'
import { Plus, X } from 'lucide-react'
import { useDashboard } from '../../dashboard'
import { Notice } from '../../ui'
import { useControl } from '../control'
import { validId } from './model'

export function ScopeSummary({ scopes }: { scopes: string[] }) {
  const { actions } = useControl()
  if (!scopes.length) return <small>未授予管理权限</small>
  return (
    <ul className="pair-scopes">
      {scopes.map(scope => {
        const [permission, app, instance] = scope.split(':')
        const names = actions.filter(item => item.local_only === false && item.permission === permission &&
          (!app || (instance ? item.scoped : item.app_scoped))).map(item => item.title)
        return (
          <li key={scope}>
            <span>{names.length ? names.join('、') : permission}</span>
            <small className="mono">{app ? app + ' / ' + (instance || '全部实例') : permission}</small>
          </li>
        )
      })}
    </ul>
  )
}

function LimitedGrant({ permission, scopes, update, wholeApp = false }: {
  wholeApp?: boolean
  permission: string
  scopes: string[]
  update: (values: string[]) => void
}) {
  const { actions } = useDashboard()
  const [app, choose] = useState('')
  const [instance, setInstance] = useState('default')
  const suggestions = useId()
  const apps = [...new Set(actions.map(item => item.app).filter(validId))]
  const value = (wholeApp ? [permission, app] : [permission, app, instance]).join(':')
  const valid = validId(app) && validId(instance) && !scopes.includes(value) && scopes.length < 128
  const limited = scopes.filter(scope => scope.startsWith(permission + ':') &&
    scope.split(':').length === (wholeApp ? 2 : 3))
  return (
    <details className="pair-limits" open={!!limited.length || undefined}>
      <summary>{wholeApp ? '按应用授权（全部实例）' : '按应用和实例授权'}</summary>
      {limited.map(item => (
        <div className="pair-actions" key={item}>
          <code>{item.slice(permission.length + 1).replace(':', ' / ')}</code>
          <button className="link danger" type="button" onClick={() => update(scopes.filter(scope => scope !== item))}
            aria-label={'移除范围 ' + item}><X size={14} />移除</button>
        </div>
      ))}
      <div className="pair-range">
        <label className="field">
          应用 ID
          <input list={suggestions} maxLength={96} value={app} autoComplete="off"
            onChange={event => choose(event.target.value.trim())} />
          <datalist id={suggestions}>{apps.map(id => <option key={id} value={id} />)}</datalist>
        </label>
        {!wholeApp && <label className="field">
          实例 ID
          <input maxLength={96} value={instance} autoComplete="off"
            onChange={event => setInstance(event.target.value.trim())} />
        </label>}
        <button className="btn small" disabled={!valid} type="button" onClick={() => update([...scopes, value])}>
          <Plus />添加范围
        </button>
      </div>
      <small>仅生效于已添加的范围。切换为全部应用前，先移除各条限定范围。</small>
    </details>
  )
}

export function ScopeEditor({ permissions, scopes, update }: {
  permissions: string[]
  scopes: string[]
  update: (values: string[]) => void
}) {
  const { actions } = useControl()
  const [search, setSearch] = useState('')
  const choices = permissions.map(id => ({
    id, entries: actions.filter(action => action.local_only === false && action.permission === id),
  })).filter(choice => choice.entries.length)
  const unavailable = scopes.filter(scope => {
    const [id, app, instance] = scope.split(':')
    return !choices.some(choice => choice.id === id && (!app || choice.entries.some(item => instance ? item.scoped : item.app_scoped)))
  })
  const filter = search.trim().toLowerCase()
  const visible = choices.filter(({ id, entries }) =>
    id.includes(filter) || entries.some(item => item.title.toLowerCase().includes(filter)))
  return (
    <fieldset className="pair-editor">
      <legend>允许中心执行的操作</legend>
      <small>已选 {scopes.length} 项。留空仅保留配对。未选权限不会自动授予。</small>
      {scopes.includes('collection.quota') && !scopes.includes('collection.write') &&
        <Notice>联网配额还需要采集设置权限。仅授予 collection.quota 无法启用联网计划。</Notice>}
      {unavailable.length > 0 && (
        <Notice>
          当前版本未提供部分已选权限。请核对后移除，或撤回全部委托。
          {unavailable.map(scope => (
            <button key={scope} type="button" className="link danger"
              onClick={() => update(scopes.filter(item => item !== scope))}>移除 {scope}</button>
          ))}
        </Notice>
      )}
      {choices.length > 8 && (
        <input type="search" aria-label="搜索可委托的操作" placeholder="按操作名称或权限 ID 筛选"
          value={search} onChange={event => setSearch(event.target.value)} />
      )}
      {filter && !!scopes.length && <details>
        <summary>已选的全部权限</summary>
        <ScopeSummary scopes={scopes} />
      </details>}
      <div className="pair-options">
        {visible.map(({ id, entries }) => {
          const all = scopes.includes(id)
          const limited = scopes.some(scope => scope.startsWith(id + ':'))
          const scoped = entries.some(item => item.scoped)
          const wholeApp = entries.some(item => item.app_scoped)
          return (
            <div className="pair-choice" key={id}>
              <label>
                <input type="checkbox" value={id} checked={all} disabled={limited || (!all && scopes.length >= 128)}
                  onChange={event => update(event.target.checked
                    ? [...scopes, id] : scopes.filter(item => item !== id))} />
                <span className="stack">
                  <span>{entries.map(item => item.title).join('、')}{(scoped || wholeApp) && ' · 全部应用和实例'}</span>
                    <small className="mono">
                      {id}{entries.some(item => ['privileged', 'sensitive_read'].includes(item.risk)) && ' · 操作时需再次验证'}
                    </small>
                </span>
              </label>
              {wholeApp && !all && <LimitedGrant wholeApp permission={id} scopes={scopes} update={update} />}
              {scoped && !all && <LimitedGrant permission={id} scopes={scopes} update={update} />}
            </div>
          )
        })}
        {!visible.length && <small>{filter ? '没有匹配的操作。' : '本机没有可委托的管理操作。'}</small>}
      </div>
      {scopes.length >= 128 && <small>已达到 128 项上限。</small>}
    </fieldset>
  )
}
