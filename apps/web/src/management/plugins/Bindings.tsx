import { useState } from 'react'
import { Empty, Notice, Panel, Pending } from '../../ui'
import { compatibleStage, parseFilters, sameFilter, stages, stageRisk, stageTitle, type Filter } from '../../proxy/filterPlan'
import { useAccess } from '../useAccess'
import { managementError } from '../review'
import { usePluginData, type Binding, type Inventory } from './model'

function BoundRow({ row, appWide }: { row: Binding; appWide: boolean }) {
  const { allowed, preview } = useAccess(row.app)
  const action = !row.app || !row.instance ? 'plugins.global_unbind' :
    appWide ? 'plugins.unbind_application' : 'plugins.unbind'
  return (
    <div className="pm-item">
      <div className="pm-row">
        <span>{row.capability} → {row.plugin}</span>
        <small>{row.app || '全局'} / {appWide ? '整应用' : row.instance || '全部实例'}</small>
        {appWide && row.instance !== 'default' ?
          <small>旧绑定 {row.instance} 会在重新绑定整个应用时列入替换范围。</small> :
          <button className="btn small" disabled={!allowed(action, row.instance)}
            onClick={() => void preview(action, { ...row })}>解除绑定</button>}
      </div>
    </div>
  )
}

export function Bindings({ data }: { data: Inventory }) {
  const [app, setApp] = useState('codex')
  const { allowed, preview } = useAccess(app)
  const [instance, setInstance] = useState('default')
  const [capability, setCapability] = useState('')
  const [plugin, setPlugin] = useState('')
  const declared = data.plugins.flatMap(p => p.capabilities)
  const capabilities = declared.filter(c => c.bindable)
  const selected = capabilities.find(c => c.id === capability)
  const global = selected?.scope === 'global'
  const application = selected?.scope === 'application'
  const target = { app: global ? '' : app, instance: global ? '' : application ? 'default' : instance }
  const options = data.plugins.filter(p => p.status === 'ready' &&
    p.capabilities.some(c => c.id === capability && c.bindable) &&
    (!p.apps.length || p.apps.includes(target.app)) &&
    (!p.instances.length || p.instances.includes(target.instance)))
  const existing = data.bindings.filter(b => !capability || b.capability === capability)
  const action = global ? 'plugins.global_bind' : application ? 'plugins.bind_application' : 'plugins.bind'
  const permitted = allowed(action, target.instance)
  return (
    <Panel title="选择能力实现" label="选择能力实现">
      <div className="pm-section">
        <p>按目标选择已启用的实现。成组能力一并调整，变更前会列出替换范围。涉及共享数据的服务需要单独交接。</p>
        <label>能力<select aria-label="能力" value={capability} onChange={e => { setCapability(e.target.value); setPlugin('') }}>
          <option value="">选择能力</option>
          {[...new Set(capabilities.map(c => c.id))].sort().map(id => <option key={id}>{id}</option>)}
        </select></label>
        {global ? <Notice>这项绑定会应用到所有应用和实例。</Notice> : <div className="pm-grid">
          <label>应用标识<input value={app} onChange={e => { setApp(e.target.value); setPlugin('') }} /></label>
          {application ? <small>整应用绑定会影响该应用的全部实例。</small> :
            <label>实例标识<input value={target.instance}
              onChange={e => { setInstance(e.target.value); setPlugin('') }} /></label>}
        </div>}
        <label>实现<select aria-label="实现" value={plugin} onChange={e => setPlugin(e.target.value)}>
          <option value="">选择已启用的实现</option>
          {options.map(item => <option value={item.id} key={item.id}>{item.id} · {item.version}</option>)}
        </select></label>
        {capability && !options.length && <small>此目标没有可用实现，请检查启用状态和声明的应用、实例。</small>}
        {selected && !permitted && <Notice>目标未委托{global ? '全局' : application ? '整应用' : '实例'}绑定权限。</Notice>}
        <button className="btn primary" disabled={!permitted || !selected || !options.some(p => p.id === plugin)}
          onClick={() => void preview(action, { ...target, plugin, capability })}>预演绑定</button>
        <strong>显式绑定</strong>
        {existing.length ? existing.map(row => (
          <BoundRow key={[row.app, row.instance, row.capability, row.plugin].join(':')} row={row}
            appWide={!!row.app && !!row.instance && declared.some(c => c.id === row.capability && c.scope === 'application')} />
        )) : <Empty title="没有显式绑定" />}
      </div>
    </Panel>
  )
}

interface Filters {
  enabled: boolean
  protocol?: string
  filters: unknown
  available_filters: unknown
}

export function Consent() {
  const [app, setApp] = useState('codex')
  const { preview, allowed } = useAccess(app)
  const target = { app }
  const { data, error } = usePluginData<Filters>('plugins.filters', target)
  const current = parseFilters(data?.filters)
  const available = parseFilters(data?.available_filters, true)
  const change = ({ stage, id, digest }: Filter, allow: boolean) =>
    void preview('plugins.content', { ...target, stage, id, digest, allow })
  return (
    <Panel title="逐阶段正文访问" label="逐阶段正文访问">
      <div className="pm-section">
        <small>每个阶段的正文访问授权对当前应用的所有实例生效。</small>
        <label>应用<select aria-label="应用" value={app} onChange={e => setApp(e.target.value)}>
          <option value="codex">Codex</option><option value="agy">Antigravity</option>
        </select></label>
        <p>先在「能力绑定」选择处理器。正文授权固定版本和摘要，处理超时或出错会中止请求。每次调整都会使旧代理会话失效。</p>
        {!allowed('plugins.filters') ? <Notice>需要目标委托查看此应用的过滤阶段授权状态。</Notice> :
          error ? <Notice>{managementError(error)}</Notice> : !data ? <Pending /> :
          !current || !available ? <Notice>目标返回的处理器信息不完整，已停止授权。</Notice> : <>
            {!data.enabled && <Notice>当前应用未启用本机代理。先配置代理，才能核准正文访问。</Notice>}
            {stages.map(stage => {
              const before = current.find(f => f.stage === stage)
              const next = available.find(f => f.stage === stage)
              const same = before && next && sameFilter(before, next)
              return (
                <article key={stage} className="pm-item" aria-label={stageTitle[stage]}>
                  <strong>{stageTitle[stage]}</strong>
                  <p>{stageRisk[stage]}</p>
                  {before ? <>
                    <span>已授权 {before.id} · {before.version}</span>
                    <code>{before.digest}</code>
                    {!same && <Notice>原授权已不匹配当前绑定。请撤回或重新核准。</Notice>}
                    <button className="btn small" disabled={!allowed('plugins.content')}
                      onClick={() => change(before, false)}>撤回本阶段授权</button>
                  </> : <small>未授权</small>}
                  {next && !same ? <>
                    <span>当前绑定 {next.id} · {next.version}</span>
                    <code>{next.digest}</code>
                    <button className="btn small" disabled={!data.enabled || !allowed('plugins.content') ||
                      !compatibleStage(stage, app, data.protocol)}
                      onClick={() => change(next, true)}>核准本阶段正文访问</button>
                  </> : !next && <small>尚未绑定可核验的 { 'gateway.filter.' + stage } 实现。</small>}
                </article>
              )
            })}
          </>}
      </div>
    </Panel>
  )
}
