import './suites.css'
import { useQuery } from '@tanstack/react-query'
import { ChevronDown, Stethoscope } from 'lucide-react'
import { appName, type Suite, type SuiteMember } from './contracts'
import { useIdentity } from './identity/Identity'
import { useDashboard } from './dashboard'
import { Badge, Notice, Panel, Table } from './ui'

const join = (items?: string[]) => items?.length ? items.join('、') : '无'
const views: Record<string,string> = {
  fleet: '机群总览', accounts: '账号', usage: '用量', analysis: '分析',
}

function memberRow(item: SuiteMember) {
  const different = item.selected != null && item.selected !== item.recommended
  return <tr key={[item.recommended,item.capability,item.app].join('/')}>
    <td><span className="stack">
      <strong>{item.recommended}</strong>
      <small>{item.optional ? item.included ? '已选可选模块' : '可选' : '必需'} · {appName(item.app) || '全局'}</small>
    </span></td>
    <td><span className="stack">
      {item.capability} · v{item.version}
      <small>{item.compatible ? '接口兼容' : item.status === 'missing' ? '未安装' : '不兼容'}{item.plugin_version && ' · v' + item.plugin_version}</small>
    </span></td>
    <td><span className="stack">
      {item.selected || '无可用实现'}
      <small>{item.explicit ? '显式绑定' : '自动选择'}{different && ' · 与推荐不同'}</small>
    </span></td>
    <td className="wrap">
      <span className="stack">
        <Badge status={item.status === 'missing' ? 'unavailable' : item.status} />
        <small>依赖　{join(item.dependencies)}</small>
        <small>已授权　{join(item.grants)}</small>
        {!!item.missing_grants?.length && <small>未授权　{join(item.missing_grants)}</small>}
        {!!item.shared_by.length && <small>引用套件　{join(item.shared_by)}</small>}
      </span>
    </td>
  </tr>
}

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
    <p className="panel-note">
      套件 v{suite.version} · 进程协议 v{suite.protocol} · {suite.views.map((v)=>views[v] ?? v).join('、')}
    </p>
    <Table columns={['推荐实现','所需接口','当前选择','推荐实现的状态与依赖']}>
      {suite.members.map(memberRow)}
    </Table>
    <p className="panel-note">
      {admin ? '在管理中心 → 插件与套件 → 套件中添加可选组件或核对移除清单。' : <>
      在本机预演 <code>agentdrome suite {installed ? 'upgrade' : 'install'} {suite.id}</code>。
      可用 <code>--include</code> 指定可选模块，核对后追加 <code>--apply</code>。
      {installed && <>移除前运行 <code>agentdrome suite remove {suite.id}</code> 检查保留清单。</>}
      </>}
    </p>
  </details>
}

const problemLabels:Record<string,string> = {
  bundled_name_conflict:'内置与外部插件重名',retained_external_data:'旧插件数据待归档',
  file_changed:'程序损坏或缺失', discovery_failed:'发现失败', incomplete_group:'能力组不完整',
  missing_grants:'依赖未授权', missing_dependencies:'依赖不可用', unavailable_binding:'绑定失效',
  ambiguous:'实现冲突', diagnostic_limit:'检查范围受限',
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
    {report.data && !report.isError && <div aria-live="polite">
      <p className="panel-note">已核对 {report.data.checked} 个插件，{report.data.issues.length} 项提示。可选模块按需启用。</p>
      {report.data.issues.map((item,i)=><div className="offer" key={i}>
        <span className="stack">
          <strong>{problemLabels[item.code] ?? item.code} · {[item.plugin,item.capability,appName(item.app || ''),item.instance].filter(Boolean).join(' / ')}</strong>
          {!!item.capabilities?.length && <small>{join(item.capabilities)}</small>}
          {item.detail && <small>{item.detail}</small>}
          <span>{item.repair}</span>
        </span>
      </div>)}
    </div>}
    {snapshot.suites.map((suite)=><SuiteDetails suite={suite} key={suite.id}/>)}
  </Panel>
}
