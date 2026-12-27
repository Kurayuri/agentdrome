import { useState } from 'react'
import { Notice } from '../../ui'
import { Gate, Target, useAccess, type App } from './shared'
import { Servers } from './projects/Servers'
import { Templates } from './projects/Templates'
import { Recipes } from './projects/Recipes'

const tabs = { 'MCP 服务': Servers, '技能与提示词': Templates, '工作区组合': Recipes }
type View = keyof typeof tabs

export function Projects() {
  const [app, choose] = useState<App>('codex')
  const [view, open] = useState<View>('MCP 服务')
  const { node, allowed } = useAccess(app)
  const Panel = tabs[view]
  return <section className="grid min-w-0 gap-4" aria-label="项目配置">
    <Target app={app} choose={choose} />
    {!allowed('projects.list') ? <Notice>目标节点尚未委托项目配置读取权限。</Notice> : <Gate>
      <div className="tabs flex-wrap">
        {(Object.keys(tabs) as View[]).map(key =>
          <button key={key} aria-pressed={key === view} onClick={() => open(key)}>{key}</button>)}
      </div>
      <small>定义与模板存入目标的共享目录。发布到用户级配置后，其他工作区也会受到影响。</small>
      <Panel app={app} key={node.id + ':' + app + ':' + view} />
    </Gate>}
  </section>
}
