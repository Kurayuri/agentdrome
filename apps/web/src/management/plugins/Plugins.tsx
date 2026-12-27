import { useState } from 'react'
import type { Diagnostics } from '../../contracts'
import { PluginReport } from '../../PluginReport'
import { Notice, Pending } from '../../ui'
import { managementError } from '../review'
import { useAccess } from '../useAccess'
import { Bindings, Consent } from './Bindings'
import { Dependencies } from './Dependencies'
import { Delivery } from './Delivery'
import { Packages } from './Packages'
import { Registry, SuiteCard } from './Registry'
import { usePluginData, type Inventory } from './model'
import './plugins.css'

const tabs = ['已登记插件', '安装与更新', '目录包', '套件', '能力绑定', '依赖视图', '正文访问', '检查插件'] as const
type Tab = (typeof tabs)[number]

function CheckPlugins({ inventory }: { inventory: ReturnType<typeof usePluginData<Inventory>> }) {
  const { allowed, preview, node } = useAccess('')
  const report = usePluginData<Diagnostics>('plugins.doctor')
  if (!allowed('plugins.doctor')) return <Notice>目标不支持检查插件或未委托此权限。</Notice>
  const listing = allowed('plugins.list')
  const fetching = report.isFetching || inventory.isFetching
  const retry = listing && allowed('plugins.retry') && !fetching && !inventory.error && inventory.data ? {
    enabled: new Set(inventory.data.plugins.filter(item => item.enabled && item.execution === 'cordis').map(item => item.id)),
    run: (id: string, generation: number) => void preview('plugins.retry', { id, generation }),
  } : undefined
  return <div className="pm-section">
    <div className="pm-row">
      <small>只读取程序摘要、依赖、绑定和运行记录，不执行插件。</small>
      <button className="btn small" disabled={fetching} onClick={() => {
        if (listing) void inventory.refetch()
        void report.refetch()
      }}>重新检查</button>
    </div>
    {report.error ? <Notice>{managementError(report.error)}</Notice> :
      report.data ? <PluginReport key={node.id} data={report.data} retry={retry} /> : <Pending />}
  </div>
}

export function Plugins() {
  const { allowed } = useAccess('')
  const [tab, select] = useState<Tab>('已登记插件')
  const inventory = usePluginData<Inventory>('plugins.list')
  const { data, error } = inventory
  return (
    <div className="pm" aria-label="插件与套件">
      <div className="pm-row" aria-label="插件功能">
        {tabs.map(title => <button key={title} className="btn small" aria-pressed={title === tab}
          onClick={() => select(title)}>{title}</button>)}
      </div>
      {tab === '正文访问' ? <Consent /> :
        tab === '检查插件' ? <CheckPlugins inventory={inventory} /> :
        !allowed('plugins.list') ? <Notice>当前目标未委托查看插件与套件。</Notice> :
        error ? <Notice>{managementError(error)}</Notice> :
        tab === '安装与更新' ? <Delivery pending={data?.pending || []} /> :
        tab === '目录包' ? <Packages listing={data} registry={() => select('已登记插件')} /> :
        !data ? <Pending /> :
        tab === '已登记插件' ? <Registry data={data} /> :
        tab === '套件' ? data.suites.map(suite => <SuiteCard key={suite.id} suite={suite} />) :
        tab === '依赖视图' ? <Dependencies data={data} /> :
        <Bindings data={data} />}
    </div>
  )
}
