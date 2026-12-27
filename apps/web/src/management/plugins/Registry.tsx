import { useState } from 'react'
import type { Suite } from '../../contracts'
import { SuiteMembers } from '../../PluginReport'
import { Empty, Panel } from '../../ui'
import { useControl } from '../control'
import { names, type Inventory, type Plugin } from './model'

const visibility: Record<string, string> = { public: '公开', local: '仅本机', private: '私有' }
const effect: Record<string, string> = { read: '读取', write: '写入', refresh: '刷新' }
const scopes = { target: '应用与实例', application: '应用', global: '全局' }

function origin(item: Plugin) {
  if (item.execution === 'builtin') return '静态内置'
  if (item.execution === 'cordis') return 'Cordis · Node.js'
  if (item.builtin) return item.execution === 'process_v1' ? '随附程序 · v1' : '随附'
  return '外部 v1'
}

function Implementation({ item, bindings }: { item: Plugin; bindings: Inventory['bindings'] }) {
  const { preview, allowed } = useControl()
  const target = { id: item.id }
  const toggle = item.enabled ? 'plugins.disable' : 'plugins.enable'
  const grant = (capability: string, allow: boolean) => void preview('plugins.authorize', { ...target, capability, allow })
  const active = bindings.filter(row => row.plugin === item.id)
  return (
    <article className="pm-item" aria-label={'插件 ' + item.id}>
      <div className="pm-row">
        <strong>{item.id} · {item.version}</strong>
        <small>{origin(item)} · {item.status === 'failed' ? '不可用' : item.enabled ? '已启用' : '已停用'}</small>
      </div>
      <span>{item.name}</span>
      {item.package && <small>目录包 {item.package} · 可单独启停。更新、回退和卸载请在「目录包」中操作。</small>}
      {item.sha256 && <code>SHA-256 {item.sha256}</code>}
      <small>应用 {names(item.apps, '不限')} · 实例 {names(item.instances, '不限')}</small>
      <small>声明权限 {names(item.permissions)}</small>
      <small>实现 {names(item.capabilities.map(cap => cap.id))}</small>
      {!!item.capabilities.length && <details>
        <summary>查看能力版本与范围</summary>
        {item.capabilities.map(cap => <div className="pm-row" key={cap.id}>
          <span>{cap.id} · v{cap.version}</span>
          <small>{visibility[cap.visibility] ?? cap.visibility} · {effect[cap.effect] ?? cap.effect}
            {' · '}{scopes[cap.scope]} · {cap.bindable ? '可绑定' : '不可直接绑定'}</small>
          {!!cap.inject?.length && <small>必需服务 {names(cap.inject)}</small>}
        </div>)}
      </details>}
      <small>绑定 {active.length ? active.map(row =>
        [row.app || '全局', row.instance || '全部实例', row.capability].join(' / ')).join('、') : '无'}</small>
      <small>已授权 {names(item.grants)}</small>
      {!!item.missing_grants.length && <small>缺少授权 {names(item.missing_grants)}</small>}
      {!item.builtin && item.requires.map(capability => {
        const granted = item.grants.includes(capability)
        return (
          <div className="pm-row" key={capability}>
            <span>{capability}</span>
            <button className="btn small" disabled={!allowed('plugins.authorize')}
              onClick={() => grant(capability, !granted)}>{granted ? '撤回' : '核准'} {capability}</button>
          </div>
        )
      })}
      {!item.package && item.previous && <small>可回退至 {item.previous.version} · {item.previous.sha256}</small>}
      <div className="pm-row">
        <button className="btn small" disabled={!allowed(toggle) || (!item.enabled && item.status === 'failed')}
          onClick={() => void preview(toggle, target)}>{item.enabled ? '停用插件' : '启用插件'}</button>
        {!item.package && item.previous && <button className="btn small" disabled={!allowed('plugins.rollback')}
          onClick={() => void preview('plugins.rollback', target)}>回退插件</button>}
        {!item.builtin && !item.package && <button className="btn small" disabled={!allowed('plugins.uninstall') || !!active.length || item.enabled}
          onClick={() => void preview('plugins.uninstall', target)}>卸载插件</button>}
      </div>
    </article>
  )
}

export function Registry({ data }: { data: Inventory }) {
  const [search, setSearch] = useState('')
  const [external, setExternal] = useState(false)
  const needle = search.trim().toLowerCase()
  const visible = data.plugins.filter(p => (!external || !p.builtin) &&
    [p.id, p.name, ...p.capabilities.map(c => c.id)].some(value => value.toLowerCase().includes(needle)))
    .sort((a, b) => Number(a.builtin) - Number(b.builtin))
  return (
    <Panel title="已登记插件" label="已登记插件">
      <div className="pm-section">
        <div className="pm-row">
          <input type="search" placeholder="插件名称、标识或能力" aria-label="搜索插件" value={search}
            onChange={e => setSearch(e.target.value)} />
          <label className="pm-check"><input type="checkbox" checked={external}
            onChange={e => setExternal(e.target.checked)} />仅外部插件</label>
        </div>
        <p>更新请到「安装与更新」选择同一插件的新版本。卸载前先解除绑定并停用，卸载会保留私有数据。</p>
        {visible.length ? visible.map(item => <Implementation key={item.id} item={item} bindings={data.bindings} />) :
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
