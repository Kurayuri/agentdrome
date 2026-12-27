import { useQuery } from '@tanstack/react-query'
import { ChevronDown, Stethoscope } from 'lucide-react'
import type { Suite } from './contracts'
import { PluginReport, SuiteMembers } from './PluginReport'
import { useIdentity } from './identity/Identity'
import { useDashboard } from './dashboard'
import { Notice, Panel } from './ui'

function SuiteDetails({suite}:{suite:Suite}) {
  const { admin } = useIdentity()
  const installed = suite.installed_version
  const required = suite.members.filter((item)=>!item.optional)
  const missing = required.filter((item)=>!item.selected).length
  const other = required.filter((item)=>item.selected && item.selected !== item.recommended).length
  return <details className="suite">
    <summary>
      <strong>{suite.name}</strong>
      <span>{installed ? '已登记 v'+installed : '未登记'}</span>
      <span>{required.length-missing} / {required.length} 必需能力可用{other > 0 && ' · '+other+' 项自选实现'}</span>
      <ChevronDown size={15}/>
    </summary>
    <SuiteMembers suite={suite} />
    <p className="panel-note">
      {admin ? '在管理中心 → 插件与套件 → 套件中添加可选组件或核对移除清单。' : <>
      在本机预演 <code>agentdrome suite {installed ? 'upgrade' : 'install'} {suite.id}</code>。
      可用 <code>--include</code> 指定可选模块，核对后追加 <code>--apply</code>。
      {installed && <>移除前运行 <code>agentdrome suite remove {suite.id}</code> 检查保留清单。</>}
      </>}
    </p>
  </details>
}


export function Suites(){
  const {api,snapshot}=useDashboard()
  const { admin } = useIdentity()
  const report=useQuery({
    queryKey:['plugin-diagnostics',snapshot.node.id,snapshot.bindings,
      snapshot.plugins.map(p=>[p.manifest.id,p.manifest.version,p.status,p.grants])],
    queryFn:({signal})=>api.doctor(signal),enabled:false,retry:false,
  })
  if(!snapshot.suites?.length) return null
  return <Panel title="本机套件" className="suites" extra={
    <button className="btn small" disabled={report.isFetching} onClick={()=>void report.refetch()}>
      <Stethoscope size={15}/>{report.isFetching?'正在核对':'检查插件'}
    </button>
  }>
    <p className="panel-note">展开查看依赖与当前绑定。{admin ? '在管理中心 → 插件与套件中预演并确认变更。' : '安装、升级和新增授权需在本机命令行确认。'}套件保留自选实现，移除时保留共享插件和数据。</p>
    {report.error && <Notice>{report.error.message}</Notice>}
    {report.data && !report.isError && <PluginReport data={report.data} />}
    {snapshot.suites.map((suite)=><SuiteDetails suite={suite} key={suite.id}/>)}
  </Panel>
}
