import { useState } from 'react'
import { Notice, Pending } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Bindings, Consent } from './Bindings'
import { Delivery } from './Delivery'
import { Registry, SuiteCard } from './Registry'
import { usePluginData, type Inventory } from './model'
import './plugins.css'

const tabs = ['已登记插件', '安装与更新', '套件', '能力绑定', '正文访问'] as const
type Tab = (typeof tabs)[number]

export function Plugins() {
  const { allowed } = useControl()
  const [tab, select] = useState<Tab>('已登记插件')
  const { data, error } = usePluginData<Inventory>('plugins.list')
  return (
    <div className="pm" aria-label="插件与套件">
      <div className="pm-row" aria-label="插件功能">
        {tabs.map(title => <button key={title} className="btn small" aria-pressed={title === tab}
          onClick={() => select(title)}>{title}</button>)}
      </div>
      {tab === '正文访问' ? <Consent /> :
        !allowed('plugins.list') ? <Notice>当前目标未委托查看插件与套件。</Notice> :
        error ? <Notice>{managementError(error)}</Notice> :
        tab === '安装与更新' ? <Delivery pending={data?.pending || []} /> :
        !data ? <Pending /> :
        tab === '已登记插件' ? <Registry data={data} /> :
        tab === '套件' ? data.suites.map(suite => <SuiteCard key={suite.id} suite={suite} />) :
        <Bindings data={data} />}
    </div>
  )
}
