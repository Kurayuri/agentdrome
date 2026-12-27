import { useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { appName } from '../../contracts'
import { Empty, Notice, Panel, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { useAccess, useDirectory, type App } from './data'
import { Catalog } from './Catalog'
import { Routing } from './Routing'
import { Attempts } from './Attempts'
import { Exchange } from './Exchange'
import { Selection } from './Selection'

const tabs = { catalog: '供应商目录', route: '路由与启动', history: '请求路径', exchange: '公开配置', selection: '原生默认' }
type Tab = keyof typeof tabs

function Workspace({ app }: { app: App }) {
  const { node, allowed, refresh } = useAccess(app)
  const [tab, navigate] = useState<Tab>('catalog')
  const [message, note] = useState('')
  const [preferred, choose] = useState('')
  const directory = useDirectory(app)
  function open(key: Tab, id = '') {
    note('')
    choose(id)
    navigate(key)
  }

  if (!allowed('providers.directory')) return <Empty title={'未获目标授权查看 ' + appName(app) + ' 供应商与代理'} />
  return (
    <Panel title={node.name + ' · ' + appName(app)} label="目标供应商与代理" extra={
      <button className="btn small" disabled={directory.isFetching} onClick={() => { note(''); refresh() }}>
        <RefreshCw size={14} />刷新目录
      </button>
    }>
      <div className="grid min-w-0 gap-4 px-4 pb-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="tabs flex-wrap" aria-label="供应商功能">
            {(Object.keys(tabs) as Tab[]).map(key =>
              <button key={key} aria-pressed={tab === key} onClick={() => open(key)}>{tabs[key]}</button>)}
          </div>
          {!directory.error && directory.data && <small>目录读取于 {time(directory.dataUpdatedAt / 1000)}</small>}
        </div>
        {message && <div role="status" className="management-ok">{message}</div>}
        {directory.error ? <Notice>{managementError(directory.error)}</Notice> :
          !directory.data ? <Pending /> :
            tab === 'catalog' ? <Catalog app={app} data={directory.data} note={note} choose={id => open('route', id)} /> :
              tab === 'route' ? <Routing app={app} data={directory.data} preferred={preferred} note={note} /> :
              tab === 'exchange' ? <Exchange app={app} data={directory.data} note={note} /> :
              tab === 'selection' ? <Selection app={app} data={directory.data} note={note} /> :
              <Attempts app={app} data={directory.data} />}
      </div>
    </Panel>
  )
}

export function Providers() {
  const { node } = useControl()
  const [app, setApp] = useState<App>('codex')
  return (
    <div className="grid min-w-0 gap-3">
      <div className="flex flex-wrap items-center gap-3">
        <label className="field">目标应用
          <select value={app} onChange={event => setApp(event.target.value as App)}>
            <option value="codex">Codex</option>
            <option value="agy">Antigravity</option>
          </select>
        </label>
        <small>按次代理仅使用目标节点本机 API 账号。查看目录和路由不会访问供应商。</small>
      </div>
      <Workspace key={node.id + ':' + app} app={app} />
    </div>
  )
}
