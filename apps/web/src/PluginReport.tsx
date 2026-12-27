import { lazy, Suspense } from 'react'
import './suites.css'
import { appName, type Diagnostics, type Suite, type SuiteMember } from './contracts'
import { Badge, Pending, Table } from './ui'
import type { ScriptRetry } from './management/plugins/diagnostics-model'

const RuntimeDiagnostics = lazy(() => import('./management/plugins/diagnostics'))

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

export function SuiteMembers({ suite }: { suite: Suite }) {
  return <>
    <p className="panel-note">
      套件 v{suite.version} · 进程协议 v{suite.protocol} · {suite.views.map((v)=>views[v] ?? v).join('、')}
    </p>
    <Table columns={['推荐实现','所需接口','当前选择','推荐实现的状态与依赖']}>
      {suite.members.map(memberRow)}
    </Table>
  </>
}

const problemLabels:Record<string,string> = {
  bundled_name_conflict:'内置与外部插件重名',retained_external_data:'旧插件数据待归档',
  file_changed:'程序损坏或缺失', discovery_failed:'发现失败', incomplete_group:'能力组不完整',
  missing_grants:'依赖未授权', missing_dependencies:'依赖不可用', unavailable_binding:'绑定失效',
  missing_global_owner:'全局绑定缺失', ambiguous:'实现冲突', diagnostic_limit:'检查范围受限',
}

export function PluginReport({ data, retry }: { data: Diagnostics; retry?: ScriptRetry }) {
  return <div>
      <p className="panel-note" aria-live="polite">已核对 {data.checked} 个插件，{data.issues.length} 项提示。可选模块按需启用。</p>
      {data.metrics || data.scripts ? <Suspense fallback={<Pending />}>
        <RuntimeDiagnostics data={data} retry={retry} />
      </Suspense> : <p className="panel-note">当前目标仅返回登记检查结果，未提供运行诊断。</p>}
      {data.issues.map((item,i)=><div className="offer" key={i}>
        <span className="stack">
          <strong>{problemLabels[item.code] ?? item.code} · {[item.plugin,item.capability,appName(item.app || ''),item.instance].filter(Boolean).join(' / ')}</strong>
          {!!item.capabilities?.length && <small>{join(item.capabilities)}</small>}
          {item.detail && <small>{item.detail}</small>}
          <span>{item.repair}</span>
        </span>
      </div>)}
    </div>
}
