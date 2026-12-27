import { useState } from 'react'
import { FolderKanban } from 'lucide-react'
import { appName } from '../contracts'
import { useDashboard } from '../dashboard'
import { Empty, Panel } from '../ui'
import { workspaceTargets, type Target } from './access'
import { useCatalog } from './controller'
import { Servers, Templates } from './Inventory'
import { Profiles } from './Profiles'
import './projects.css'

const tabs = {
  'mcp.list': { title: 'MCP 服务', component: Servers },
  'resources.list': { title: '技能与提示词', component: Templates },
  'projects.list': { title: '工作区组合', component: Profiles },
}

export default function Projects() {
  const dashboard = useDashboard()
  const {
    local, openManagement,
    snapshot: { node, supports_expected_plugin },
    switchTo,
  } = dashboard
  if (openManagement) return (
    <Panel title="项目配置" extra={
      <button className="btn primary small" onClick={() => openManagement('projects')}>管理项目配置</button>
    }>
      <p className="panel-note">在 {node.name} 管理 MCP 服务、技能、提示词和工作区组合。
        发布前可核对应用范围与文件变更，发布后可复核结果。</p>
    </Panel>
  )
  if (node.id !== local.id)
    return (
      <Empty title="项目配置仅在本机维护" icon={FolderKanban}>
        <button className="btn small" onClick={() => switchTo(local)}>
          返回 {local.name}
        </button>
      </Empty>
    )
  if (!node.online || !supports_expected_plugin) return <Empty title="请先连接支持插件核对的本机宿主" />
  const targets = workspaceTargets(dashboard)
  if (!targets.length) return <Empty title="当前没有可用的项目配置，请检查插件与授权" />
  return <ProjectTabs key={node.id} targets={targets} />
}

function ProjectTabs({ targets }: { targets: ReturnType<typeof workspaceTargets> }) {
  const [app, setApp] = useState(targets[0].app)
  const [section, setSection] = useState(targets[0].sections[0])
  const target = targets.find(item => item.app === app) ?? targets[0]
  const selected = target.sections.includes(section) ? section : target.sections[0]
  const catalog = useCatalog(target.app)
  // Adopt the fallback before rendering children. Restoring an old grant must
  // not take the user away from the page they are now editing.
  if (app !== target.app) setApp(target.app)
  if (section !== selected) setSection(selected)
  const View = tabs[selected].component
  return (
    <div className="project-config">
      <div className="project-switch">
        <div className="tabs" role="group" aria-label="配置类型">
          {target.sections.map(id => (
            <button key={id} aria-pressed={selected === id} onClick={() => setSection(id)}>
              {tabs[id].title}
            </button>
          ))}
        </div>
        <label className="filter">
          <span>目标应用</span>
          <select value={target.app} onChange={(event) => setApp(event.target.value as Target)}>
            {targets.map(({ app }) => (
              <option key={app} value={app}>
                {appName(app)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <View key={target.app} catalog={catalog} />
    </div>
  )
}
