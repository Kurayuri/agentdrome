import { useState } from 'react'
import type { Suite } from '../../contracts'
import { SuiteMembers } from '../../PluginReport'
import { Empty, Panel } from '../../ui'
import { useControl } from '../control'
import { ServiceDetails } from './ServiceDetails'
import { names, type Inventory, type Plugin } from './model'
import { count, distribution, implementation, origin, types } from './service-model'

const visibility: Record<string, string> = { public: '公开', local: '仅本机', private: '私有' }
const effect: Record<string, string> = { read: '读取', write: '写入', refresh: '刷新' }
const scopes = { target: '应用与实例', application: '应用', global: '全局' }

function Implementation({ item, inventory }: { item: Plugin; inventory: Inventory }) {
  const { preview, allowed } = useControl()
  const [service, choose] = useState('')
  const target = { id: item.id }
  const toggle = item.enabled ? 'plugins.disable' : 'plugins.enable'
  const grant = (capability: string, allow: boolean) => void preview('plugins.authorize', { ...target, capability, allow })
  const active = inventory.bindings.filter(row => row.plugin === item.id)
  const bundled = distribution(item)
  const standalone = !bundled && !item.package && item.execution !== 'cordis'
  return (
    <article className="pm-item" aria-label={'插件 ' + item.id}>
      <div className="pm-row">
        <strong>{item.id} · {item.version}</strong>
        <small>{origin(item)} · 启用意图 {item.enabled ? '已启用' : '已停用'}</small>
      </div>
      <span>{item.name}</span>
      <small>来源 {bundled ? '宿主发行包' : item.package ? '本地目录包' : '独立安装'}
        {item.status === 'failed' && ' · 登记核验失败，请先检查插件'}
        {item.status === 'pending' && ' · 等待登记'}</small>
      {item.package && <small>目录包 {item.package} · 可单独启停。更新、回退和卸载请在「目录包」中操作。</small>}
      {item.sha256 && <code>SHA-256 {item.sha256}</code>}
      <small>应用 {names(item.apps, '不限')} · 实例 {names(item.instances, '不限')}</small>
      <small>声明权限 {names(item.permissions)}</small>
      <small>实现 {names(item.capabilities.map(cap => cap.id))}</small>
      {!!item.capabilities.length && <details onToggle={e => { if (!e.currentTarget.open) choose('') }}>
        <summary>查看能力版本与范围</summary>
        {item.capabilities.map(cap => <div className="service-entry" key={cap.id}>
          <div className="pm-row">
            <span>{cap.id} · v{cap.version}</span>
            <small>{visibility[cap.visibility] ?? cap.visibility} · {effect[cap.effect] ?? cap.effect}
              {' · '}{scopes[cap.scope]} · {cap.bindable ? '可绑定' : '不可直接绑定'}</small>
            <button className="btn small" aria-expanded={service === cap.id}
              aria-label={(service === cap.id ? '收起服务 ' : '查看服务 ') + cap.id}
              onClick={() => choose(service === cap.id ? '' : cap.id)}>
              {service === cap.id ? '收起详情' : '查看服务'}
            </button>
          </div>
          {!!cap.inject?.length && <small>必需服务 {names(cap.inject)}</small>}
          {service === cap.id && <ServiceDetails item={item} inventory={inventory} capability={cap} />}
        </div>)}
      </details>}
      <small>绑定 {active.length ? active.map(row =>
        [row.app || '全局', row.instance || '全部实例', row.capability].join(' / ')).join('、') : '无'}</small>
      <small>已授权 {names(item.grants)}</small>
      {!!item.missing_grants.length && <small>缺少授权 {names(item.missing_grants)}</small>}
      {!bundled && item.requires.map(capability => {
        const granted = item.grants.includes(capability)
        return (
          <div className="pm-row" key={capability}>
            <span>{capability}</span>
            <button className="btn small" disabled={!allowed('plugins.authorize')}
              onClick={() => grant(capability, !granted)}>{granted ? '撤回' : '核准'} {capability}</button>
          </div>
        )
      })}
      {standalone && item.previous && <small>可回退至 {item.previous.version} · {item.previous.sha256}</small>}
      <div className="pm-row">
        <button className="btn small" disabled={!allowed(toggle) || (!item.enabled && item.status === 'failed')}
          onClick={() => void preview(toggle, target)}>{item.enabled ? '停用插件' : '启用插件'}</button>
        {standalone && item.previous && <button className="btn small" disabled={!allowed('plugins.rollback')}
          onClick={() => void preview('plugins.rollback', target)}>回退插件</button>}
        {standalone && <button className="btn small" disabled={!allowed('plugins.uninstall') || !!active.length || item.enabled}
          onClick={() => void preview('plugins.uninstall', target)}>卸载插件</button>}
      </div>
    </article>
  )
}

export function Registry({ data }: { data: Inventory }) {
  const { node } = useControl()
  const [search, setSearch] = useState('')
  const [category, select] = useState('')
  const needle = search.trim().toLowerCase()
  const visible = data.plugins.filter(p => (category === 'installed' ? !distribution(p) : !category || implementation(p) === category) &&
    [p.id, p.name, p.package || '', ...p.capabilities.map(c => c.id)].some(value => value.toLowerCase().includes(needle)))
    .sort((a, b) => Number(distribution(a)) - Number(distribution(b)))
  return (
    <Panel title="已登记插件" label="已登记插件" extra={<small>{node.name} · {count(data.generation) ?
      '登记表第 ' + data.generation + ' 代' : '未提供登记表代际'}</small>}>
      <div className="pm-section">
        <div className="pm-row">
          <input type="search" placeholder="名称、标识、目录包或能力" aria-label="搜索插件" value={search}
            onChange={e => setSearch(e.target.value)} />
          <select aria-label="筛选插件类型" value={category} onChange={e => select(e.target.value)}>
            <option value="">全部类型</option>
            <option value="installed">仅外部插件</option>
            {Object.entries(types).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
          </select>
          <small>显示 {visible.length} / {data.plugins.length} 个插件</small>
        </div>
        <p>展开能力查看实际服务与候选。单文件更新请到「安装与更新」，目录包在「目录包」中管理。卸载前先解除绑定并停用，卸载会保留私有数据。</p>
        {visible.length ? visible.map(item => <Implementation key={node.id + '/' + item.id} item={item} inventory={data} />) :
          <Empty title="没有符合条件的插件" />}
      </div>
    </Panel>
  )
}

export function SuiteCard({ suite }: { suite: Suite }) {
  const { preview, allowed } = useControl()
  const [extras, setExtras] = useState<string[]>([])
  const installed = !!suite.installed_version
  const options = [...new Set(suite.members.filter(row => row.optional && !row.included).map(row => row.recommended))]
  const change = (action: string) => void preview('plugins.suite', {
    id: suite.id, action, include: action === 'remove' ? [] : extras.filter(id => options.includes(id)),
  }, () => setExtras([]))
  return (
    <Panel title={suite.name} label={'套件 ' + suite.id} extra={<small>{installed ? '已安装 ' + suite.installed_version : '未安装'}</small>}>
      <div className="pm-section">
        <small>发行版本 {suite.version} · 保留自选实现、共享组件与数据。</small>
        <details className="suite">
          <summary>查看依赖与版本</summary>
          <SuiteMembers suite={suite} />
        </details>
        {suite.members.filter(row => !row.optional || row.included).map(row =>
          <div key={[row.app, row.recommended, row.capability].join(':')} className="pm-row">
            <span>{row.capability} · {row.selected || '未就绪'}</span>
            <small>{row.explicit ? '已显式绑定' : '推荐 ' + row.recommended}
              {row.shared_by.length > 1 && ' · 共享于 ' + names(row.shared_by)}</small>
          </div>)}
        {options.length > 0 && <>
          <strong>可选组件</strong>
          <div className="pm-row">
            {options.map(id => <label className="pm-check" key={id}>
              <input type="checkbox" checked={extras.includes(id)}
                onChange={e => setExtras(e.target.checked ? [...extras, id] : extras.filter(i => i !== id))} />{id}
            </label>)}
          </div>
        </>}
        <div className="pm-row">
          <button className="btn primary" disabled={!allowed('plugins.suite')}
            onClick={() => change(installed ? 'upgrade' : 'install')}>{installed ? '更新套件' : '安装套件'}</button>
          {installed && <button className="btn" disabled={!allowed('plugins.suite')}
            onClick={() => change('remove')}>卸载套件</button>}
        </div>
      </div>
    </Panel>
  )
}
