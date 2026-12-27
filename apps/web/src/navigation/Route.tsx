import { lazy } from 'react'
import { useDashboard } from '../dashboard'
import { Agents, AuditLog, Nodes, Overview } from '../Overview'
import { LocalSettings } from '../LocalSettings'
import { JobHistory } from '../JobHistory'
import { ProbeJobs } from '../ProbeJobs'
import { actionKey, scope } from '../contracts'
import { Empty, Panel, translate } from '../ui'
import type { Page } from './catalog'

const Analysis = lazy(() => import('../analysis/Analysis'))
const Projects = lazy(() => import('../projects/Projects'))
const Accounts = lazy(() => import('../Accounts').then(({ Accounts }) => ({ default: Accounts })))
const Plugins = lazy(() => import('../Plugins').then(({ Plugins }) => ({ default: Plugins })))
const Usage = lazy(() => import('../Usage').then(({ Usage }) => ({ default: Usage })))
const Reader = lazy(() => import('../reader/Reader'))
const PackageRoute = lazy(() => import('./PackageRoute'))
const DirectoryPage = lazy(() => import('./DirectoryPage'))

function Jobs() {
  return <><JobHistory /><ProbeJobs /></>
}

const components = {
  overview: Overview, nodes: Nodes, agents: Agents, accounts: Accounts, projects: Projects,
  usage: Usage, analysis: Analysis, reader: Reader, plugins: Plugins, audit: AuditLog, settings: LocalSettings, jobs: Jobs,
}

export function Route({ page, missing }: { page: Page; missing: boolean | 'dependencies' }) {
  const { launch, openManagement } = useDashboard()
  const entry = page.contribution
  if (missing) return (
    <Empty title="该入口在当前节点不可用">
      {missing === 'dependencies' && openManagement ? (
        <>在“依赖视图”中查看缺少的服务或绑定。
          <button className="link" onClick={() => openManagement('plugins')}>打开插件与套件</button>
        </>
      ) : <>请核对插件状态、权限和能力绑定。<a href="#plugins">查看插件管理</a></>}
    </Empty>
  )
  if (!entry) {
    const Component = components[page.id as keyof typeof components]
    return <Component />
  }
  if (entry.packageEntry) {
    const target = entry.packageEntry
    return <PackageRoute key={JSON.stringify(target)} entry={target} />
  }
  if (entry.viewKey) return <Analysis initial={entry.viewKey} />
  if (entry.native === 'simulation') return <Analysis initial="simulation" />
  if (entry.native) return <DirectoryPage target={entry.native} />
  // A generic page is an action chooser. A URL or plugin hint cannot trigger RPC.
  return (
    <Panel title={'插件 · ' + entry.plugin}>
      <div className="choices">
        {entry.actions.map(a => (
          <button key={actionKey(a)} onClick={() => launch({ action: a })}>
            <span className="stack">
              <strong>{[scope(a), a.capability.title].filter(Boolean).join(' · ')}</strong>
              <small>{a.capability.id}</small>
            </span>
            <span className="ml-auto muted">{translate(a.capability.effect)}</span>
          </button>
        ))}
      </div>
    </Panel>
  )
}
