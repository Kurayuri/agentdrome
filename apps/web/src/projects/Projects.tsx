import { useState } from 'react'
import { FolderKanban } from 'lucide-react'
import { appName } from '../contracts'
import { useDashboard } from '../dashboard'
import { Empty } from '../ui'
import { useCatalog, type Target } from './controller'
import { Servers, Templates } from './Inventory'
import { Profiles } from './Profiles'
import './projects.css'

const tabs = [
  { title: 'MCP 服务', component: Servers },
  { title: '技能与提示词', component: Templates },
  { title: '工作区组合', component: Profiles },
]

export default function Projects() {
  const {
    local,
    snapshot: { node, supports_expected_plugin },
    switchTo,
  } = useDashboard()
  const [target, setTarget] = useState<Target>('codex')
  const [section, setSection] = useState(0)
  const catalog = useCatalog(target)
  if (node.id !== local.id)
    return (
      <Empty title="项目配置仅在本机维护" icon={FolderKanban}>
        <button className="btn small" onClick={() => switchTo(local)}>
          返回 {local.name}
        </button>
      </Empty>
    )
  if (!node.online || !supports_expected_plugin) return <Empty title="请先连接支持插件核对的本机宿主" />
  const View = tabs[section].component
  return (
    <div className="project-config">
      <div className="project-switch">
        <div className="tabs" role="group" aria-label="配置类型">
          {tabs.map(({ title }, index) => (
            <button key={title} aria-pressed={section === index} onClick={() => setSection(index)}>
              {title}
            </button>
          ))}
        </div>
        <label className="filter">
          <span>目标应用</span>
          <select value={target} onChange={(event) => setTarget(event.target.value as Target)}>
            {(['codex', 'agy'] as const).map((app) => (
              <option key={app} value={app}>
                {appName(app)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <View key={target} catalog={catalog} />
    </div>
  )
}
