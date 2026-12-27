import { useContext } from 'react'
import { Workspace } from '../../dashboard'
import { Notice, translate } from '../../ui'
import { stageRisk, stageTitle, type Filter } from '../../proxy/filterPlan'
import type { Status } from '../../proxy/routes'
import type { Draft } from '../review'
import { useAccess } from '../useAccess'
import { checkReapproval, pendingReapproval } from './reapproval-model'

const renew = 'providers.reapprove'

function useTarget(app: string, active = true) {
  const { allowed, preview, node, actions } = useAccess(app)
  const snapshot = useContext(Workspace)?.snapshot
  const version = snapshot?.node.id === node.id && node.online && snapshot.node.online
    ? snapshot.host_version : undefined
  const action = active ? actions.find(a => a.id === renew) : undefined
  const permitted = action?.risk === 'privileged' && action.permission === 'providers.configure' &&
    action.app_scoped && allowed(renew) && allowed('providers.status') && allowed('plugins.content')
  return { node, version, preview, permitted, action }
}

function Consent({ filters }: { filters: Filter[] }) {
  return filters.map(item => (
    <div className="grid min-w-0 gap-1" key={item.stage}>
      <strong>{stageTitle[item.stage]} · {item.id} · {item.version}</strong>
      <span>{stageRisk[item.stage]}处理失败或超时将中止请求。</span>
      <code className="break-all">SHA-256 · {item.digest}</code>
    </div>
  ))
}

export function Reapproval({ status }: { status: Status }) {
  const { app } = status
  const { version, action, permitted, preview } = useTarget(app)
  const candidate = pendingReapproval(status, version)
  if (!candidate || !action) return (
    <Notice>当前路由已核准正文处理。更换供应商前请先在「插件与套件」撤回对应阶段授权，或停用此路由。</Notice>
  )
  const { route, filters } = candidate
  return (
    <section className="grid min-w-0 gap-2" aria-label="重新核准代理">
      <strong>协议适配器已升级 · gateway {route.adapter.version} → {version}</strong>
      <p>预演会核对原路由与正文授权，不向供应商发请求。若供应商、账号或处理器等也有变化，请先在「插件与套件」撤回相应正文授权，再配置路由。</p>
      <Consent filters={filters} />
      {!permitted && <Notice>同一应用需要路由读取（providers.read）、代理配置（providers.configure）和正文授权（plugins.content）三项权限。</Notice>}
      <button className="btn primary justify-self-start" disabled={!permitted}
        onClick={() => void preview(renew, { app, instance: 'default', generation: route.generation })}>
        预演重新核准
      </button>
    </section>
  )
}

export function useReapproval({ action, operation, review }: Draft) {
  const { app, instance } = operation.scope ?? {}
  const { node, version, permitted } = useTarget(app, action.id === renew)
  if (action.id !== renew || operation.action !== renew || operation.node !== node.id || !permitted ||
      action.risk !== 'privileged' || action.permission !== 'providers.configure' || !action.app_scoped ||
      instance !== 'default' || (app !== 'codex' && app !== 'agy')) return
  return checkReapproval(review, app, version)
}

export function GatewayReview({ plan }: { plan: NonNullable<ReturnType<typeof checkReapproval>> }) {
  const { route, next, candidates, filters } = plan
  return (
    <section className="grid min-w-0 gap-3" aria-label="原路由重新核准明细">
      <strong>协议适配器 · gateway {route.adapter.version} → {next.adapter.version}</strong>
      <small>原路由代际 · {route.generation}</small>
      {route.routing && next.routing && <div className="grid min-w-0 gap-1">
        <strong>策略 · {route.routing.selector.id} · {route.routing.selector.version} → {next.routing.selector.version}</strong>
        {route.routing.selector.digest && <code className="break-all">SHA-256 · {route.routing.selector.digest}</code>}
      </div>}
      <span>{route.routing?.allow_retry ? '保留原有有限重试许可。Web 不支持启动允许重试的路由。' : '失败不会自动重发'}</span>
      {candidates.map(({ route: item, weight }, index) => (
        <div key={item.provider_id} className="grid min-w-0 gap-1">
          <strong>{index ? '备选 ' + index : '主供应商'} · {item.name} · 权重 {weight}</strong>
          <span>{item.model} · {translate(item.protocol)} · {item.base_url}</span>
          <small>供应商 {item.provider_id} · 修订 {item.provider_revision}</small>
          <small>账号 {item.account_id} · 修订 {item.account_revision}</small>
        </div>
      ))}
      <strong>所有候选继续使用以下正文授权</strong>
      <Consent filters={filters} />
      <Notice>确认后旧代理凭据失效。此操作不会启动进程或重发请求。</Notice>
      <p>{plan.impact}</p>
      <small>{plan.recovery}</small>
    </section>
  )
}
