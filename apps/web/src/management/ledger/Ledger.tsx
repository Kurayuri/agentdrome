import { useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { applicationIds, appName } from '../../applications'
import { useDashboard } from '../../dashboard'
import { Empty, Panel } from '../../ui'
import { useControl } from '../control'
import { Archives } from './Archives'
import { Queues } from './Queues'
import { Sources } from './Sources'
import { granted } from './data'

const names = { archives: '备份与恢复', sources: '来源与维护', queue: '投递与隔离' }
type Pane = keyof typeof names

export function Ledger() {
  const { actions } = useDashboard()
  const { allowed, scopes, refresh, node, local } = useControl()
  const [selected, choose] = useState('')
  const [tab, switchTo] = useState<Pane>('archives')
  const apps = applicationIds(actions).filter(app => granted(scopes, 'ledger.read', app))
  const app = apps.includes(selected) ? selected : apps[0]
  const available = (Object.keys(names) as Pane[]).filter(pane => pane === 'archives' ?
    allowed('ledger.backups') : app && allowed(pane === 'queue' ? 'ledger.delivery' : 'ledger.sources'))
  const current = available.includes(tab) ? tab : available[0]
  if (!current) return <Empty title="目标未委托账本与投递权限" />
  return (
    <Panel title="账本与投递" label="账本与投递"
      extra={<button className="btn" onClick={refresh}><RefreshCw size={15} />回读账本</button>}>
      <div className="stack">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="tabs" aria-label="账本操作">
            {available.map(id => <button key={id} aria-pressed={current === id}
              onClick={() => switchTo(id)}>{names[id]}</button>)}
          </div>
          {current !== 'archives' && <label className="field">账本应用
            <select value={app} onChange={event => choose(event.target.value)}>
              {apps.map(id => <option value={id} key={id}>{appName(id)}</option>)}
            </select>
          </label>}
        </div>
        <small className="[overflow-wrap:anywhere]">执行节点 {node.name} · {node.id}</small>
        {current !== 'archives' && <small>所选应用包含全部实例和历史记录。整本备份和恢复需要全局委托。</small>}
        <div key={JSON.stringify([local.id, node.id, current, app, scopes])} className="min-w-0">
          {current === 'archives' ? <Archives /> : current === 'sources' ? <Sources app={app} /> : <Queues app={app} />}
        </div>
      </div>
    </Panel>
  )
}
