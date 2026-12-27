import { useId, useState } from 'react'
import { appName, type Diagnostics } from '../../contracts'
import { Notice, Pending, number } from '../../ui'
import { managementError } from '../review'
import { useAccess } from '../useAccess'
import { category, states, validScripts } from './diagnostics-model'
import { usePluginData, type Capability, type Inventory, type Plugin } from './model'
import { explain, validLookup, type Lookup } from './resolution'
import { availability, bindingAction, count, execution, origin, validService, type ServiceReport } from './service-model'
import './service-details.css'

function Script({ id, generation }: { id: string; generation: number }) {
  const { data, isFetching, error } = usePluginData<Diagnostics>('plugins.doctor')
  if (isFetching) return <Pending />
  if (error || !validScripts(data?.scripts)) return <small>无法核对脚本运行状态，请查看「检查插件」。</small>
  const scripts = data.scripts
  const worker = scripts.plugins.find(row => row.plugin === id)
  if (scripts.generation !== generation || (worker && worker.generation !== generation))
    return <small>脚本代际已变化，请重新核对。</small>
  if (scripts.mode !== 'service' || !worker) return <small>当前没有此组件的常驻脚本状态。</small>
  return <div className={worker.state === 'ready' ? '' : 'service-waiting'}>
    脚本 {id} · {states[worker.state]}
    {worker.last_error && ' · 最近错误 ' + category(worker.last_error, true)}
    {worker.state !== 'ready' && '。请到「检查插件」查看恢复情况。'}
  </div>
}

function Candidates({ result, capability, inventory }: {
  result: ServiceReport; capability: Capability; inventory: Inventory
}) {
  const { allowed, preview } = useAccess(result.app)
  const scoped = capability.scope === 'global' || !!result.app
  const canBind = scoped && capability.bindable && count(inventory.generation)
  const action = bindingAction(capability, result, '').action
  const permitted = allowed(action, result.instance)
  return <section className="service-candidates" aria-label="服务候选">
    <strong>候选实现</strong>
    {!capability.bindable ? <small>此能力不能直接绑定。共享数据服务请在状态交接中核对。</small> :
      !scoped ? <small>指定应用后才能绑定。</small> :
      !canBind ? <small>目标未提供登记表代际，无法从此处切换。</small> :
      !permitted && <small>当前目标未委托此范围的绑定。</small>}
    {!result.candidates.length && !result.omitted && <small>未找到匹配实现。</small>}
    {result.candidates.map(row => {
      const item = inventory.plugins.find(plugin => plugin.id === row.plugin)
      const cap = item?.capabilities.find(c => c.id === result.capability && c.version === result.version)
      const candidate = cap?.bindable && cap.scope === capability.scope && item?.enabled &&
        item.status === 'ready' && row.version === result.version &&
        (row.reason === 'eligible' || row.reason === 'bound_elsewhere')
      const { input } = bindingAction(capability, result, row.plugin)
      return <div className="service-candidate" key={row.plugin}>
        <span>{row.plugin}{row.version !== null && ' · v' + row.version}</span>
        {item && <small>{origin(item)}{item.package && ' · 目录包 ' + item.package}</small>}
        <small>{explain(row.reason)}</small>
        {candidate && canBind && permitted && <button className="btn small"
          onClick={() => void preview(action, input)}>预演绑定到 {row.plugin}</button>}
      </div>
    })}
    {result.omitted > 0 && <small>另有 {number(result.omitted)} 个候选未列出。</small>}
  </section>
}

function Resolved({ inventory, capability, target }: {
  inventory: Inventory; capability: Capability; target: Lookup
}) {
  const { node, allowed, refresh } = useAccess('')
  const { data, error, isFetching } = usePluginData<unknown>('plugins.resolve', target)
  if (isFetching) return <Pending />
  if (error) return <Notice>{managementError(error)}</Notice>
  if (!validService(data, node.id, target)) return <Notice>服务解析结果不完整或与目标不符。请核对目标版本并刷新。</Notice>
  if (inventory.generation !== undefined && data.generation !== inventory.generation)
    return <Notice>登记表已变化，请重新核对后再切换。 <button className="btn small" onClick={refresh}>回读登记表</button></Notice>
  const { selected, via, owner, binding, state, dependencies } = data
  const cause = dependencies?.reason || data.error?.code
  const service = inventory.plugins.find(plugin => plugin.id === state?.plugin)
  return <section className="service-result" aria-label="实际服务状态">
    <small>{node.name} · {appName(target.app) || '未指定应用'} / {target.instance} · 登记表第 {data.generation} 代</small>
    <strong>选中实现　{selected || '无'}{via && ' · ' + explain(via)}</strong>
    {binding ? <small>生效绑定 {binding.capability} → {binding.plugin} · {binding.app || '全局'} / {binding.instance || '全部实例'}</small> :
      owner ? <small>目标指定 {owner}</small> : <small>没有显式绑定</small>}
    {state && <>
      <span>{state.plugin} · 启用意图 {state.intent === 'enabled' ? '已启用' : '已停用'}
        {state.availability && ' · ' + availability[state.availability]}</span>
      <small>{state.generation ? '服务第 ' + state.generation + ' 代' : '服务尚未激活'}
        {' · '}{execution[state.execution]} · 活动调用 {number(state.active)}</small>
    </>}
    {cause && <div className="service-waiting">{explain(cause)}</div>}
    {!!dependencies?.chain.length && <span>阻塞链 {dependencies.chain.map(p => p.capability + ' · v' + p.version).join(' → ')}</span>}
    {service?.execution === 'cordis' && state?.intent === 'enabled' && (allowed('plugins.doctor') ?
      <Script id={service.id} generation={data.generation} /> : <small>未委托核对脚本运行状态。</small>)}
    <Candidates inventory={inventory} capability={capability} result={data} />
  </section>
}

export function ServiceDetails({ item, capability, inventory }: {
  item: Plugin; capability: Capability; inventory: Inventory
}) {
  const { actions, allowed } = useAccess('')
  const global = capability.scope === 'global'
  const application = capability.scope === 'application'
  const id = useId()
  const [app, choose] = useState(global ? '' : item.apps[0] || 'codex')
  const [instance, setInstance] = useState(global || application ? 'default' : item.instances[0] || 'default')
  const initial = { app, instance, capability: capability.id, version: capability.version }
  const [target, setTarget] = useState<Lookup | null>(validLookup(initial) ? initial : null)
  const [revision, change] = useState(0)
  if (!actions.some(action => action.id === 'plugins.resolve'))
    return <Notice>当前目标不提供服务解析，请先升级目标节点。</Notice>
  if (!allowed('plugins.resolve')) return <Notice>当前目标未委托查看服务解析。</Notice>
  const valid = validLookup(initial)
  return <section className="service-detail" aria-label={'服务详情 ' + capability.id}>
    <strong>{capability.id} · v{capability.version}</strong>
    <small>核对当前目标的绑定和依赖，不执行插件。{global ? '全局绑定影响全部应用和实例。' :
      application ? '整应用绑定影响该应用的全部实例。' : '按应用和实例分别核对。'}</small>
    <form onSubmit={e => { e.preventDefault(); if (valid) { setTarget(initial); change(n => n + 1) } }}>
      {!global && <>
        <label>应用标识<input value={app} maxLength={96} list={id + '-apps'}
          onChange={e => { choose(e.currentTarget.value); setTarget(null) }} /></label>
        <datalist id={id + '-apps'}>{item.apps.map(name => <option key={name} value={name} />)}</datalist>
        {!application && <>
          <label>实例标识<input value={instance} maxLength={96} list={id + '-instances'}
            onChange={e => { setInstance(e.currentTarget.value); setTarget(null) }} /></label>
          <datalist id={id + '-instances'}>{item.instances.map(name => <option key={name} value={name} />)}</datalist>
        </>}
      </>}
      <button type="submit" className="btn small" disabled={!valid}>核对服务</button>
    </form>
    {!valid && <small>请核对应用和实例标识。</small>}
    {target && <Resolved key={revision} inventory={inventory} target={target} capability={capability} />}
  </section>
}
