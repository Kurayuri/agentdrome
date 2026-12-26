import { useState } from 'react'
import { appName, findAction, type Action } from './contracts'
import { useDashboard, useReadEach } from './dashboard'
import type { Directory } from './ProviderTools'
import { AgentName, Badge, Notice, Pending, translate } from './ui'

type Route = {
  app: string
  adapter: { id: string; version: string; digest: string | null }
  provider_id: string
  provider_revision: number
  account_id: string
  account_revision: number
  name: string
  protocol: string
  model: string
  base_url: string
}
type Status = { app: string; enabled: boolean; ready: boolean; route: Route | null; message: string }

export function availableProxy(actions: Action[], local: boolean) {
  return (
    local &&
    actions.some(
      (a) =>
        a.capability.id === 'proxy.status' &&
        a.capability.effect === 'read' &&
        a.instance === 'default' &&
        ['codex', 'agy'].includes(a.app),
    )
  )
}

function command(app: string, protocol: string) {
  return protocol === 'chat' || protocol === 'anthropic'
    ? 'agentdrome proxy exec codex -- <兼容命令>'
    : 'agentdrome launch ' + app + ' --proxy'
}

function RouteEditor({ status, people, items }: Directory & { status: Status }) {
  const { actions, launch } = useDashboard()
  const { app, route, enabled, ready } = status
  const title = appName(app)
  const configure = findAction(actions, 'proxy.configure', app)
  const [choice, setChoice] = useState('')
  const protocols = app === 'agy' ? ['gemini'] : ['responses', 'chat', 'anthropic']
  const options = items.filter(
    (p) =>
      p.app === app &&
      p.custody === 'local' &&
      !p.assigned &&
      protocols.includes(p.protocol) &&
      people.some(
        (a) =>
          a.id === p.account_id &&
          a.app === app &&
          a.kind === 'api_key' &&
          a.custody === 'local' &&
          a.status === 'ready',
      ),
  )
  const selected = options.find((p) => p.id === choice)
  const current =
    enabled &&
    ready &&
    selected &&
    route?.provider_id === selected.id &&
    route.provider_revision === selected.revision
  const active = people.find((a) => a.id === route?.account_id && a.app === app)
  const canConfigure = configure?.capability.effect === 'write' && configure.app === app
  function change(enable: boolean) {
    if (!canConfigure || (enable && !selected)) return
    launch({
      action: configure,
      title: (enable ? (enabled ? '更新' : '启用') : '停用') + ' ' + title + ' 本机代理',
      fixed: true,
      input: enable ? { enabled: true, provider_id: choice } : { enabled: false },
    })
  }

  return (
    <section
      aria-label={title + ' 本机代理'}
      className="grid min-w-0 gap-3 border-t border-slate-200 px-5 py-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <AgentName app={app} />
        <Badge status={enabled ? (ready ? 'ready' : 'unavailable') : 'disabled'} />
      </div>
      {enabled && route && (
        <div className="stack">
          <strong>
            {route.name} · v{route.provider_revision} · {route.model}
          </strong>
          <small>
            {translate(route.protocol)} · {route.base_url}
          </small>
          <small>
            账号 {active?.name || route.account_id} · v{route.account_revision}
          </small>
          <small>
            收发请求正文的协议插件 · {route.adapter.id} v{route.adapter.version}
          </small>
        </div>
      )}
      {status.message && <div className="helper [overflow-wrap:anywhere]">{status.message}</div>}
      {enabled && ready && route && (
        <div className="stack">
          <small>
            {['chat', 'anthropic'].includes(route.protocol)
              ? '仅用于支持此协议的外部命令，原生 Codex 不支持此协议。'
              : '在当前机器的终端按次使用'}
          </small>
          <code className="mono rounded-md bg-slate-50 px-3 py-2 [overflow-wrap:anywhere]">
            {command(app, route.protocol)}
          </code>
        </div>
      )}
      {canConfigure && (
        <>
          {options.length ? (
            <label className="field min-w-0">
              {title} 代理供应商
              <select
                value={selected?.id ?? ''}
                className="min-w-0 w-full"
                onChange={(e) => setChoice(e.target.value)}
              >
                <option value="">请选择本机供应商</option>
                {options.map((p) => (
                  <option value={p.id} key={p.id}>
                    {p.name} · {translate(p.protocol)} · {p.model} · v{p.revision}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <p className="helper">请先为 {title} 添加已就绪的本机 API 密钥账号和对应供应商。</p>
          )}
          {selected && !current && (
            <div className="stack">
              <small>{selected.base_url}</small>
              <small>使用方式 · {command(app, selected.protocol)}</small>
            </div>
          )}
          <div className="flex flex-wrap gap-2">
            {!!options.length && (
              <button
                type="button"
                className="btn small primary"
                disabled={!selected || !!current}
                onClick={() => change(true)}
              >
                {enabled ? '预览更新' : '预览启用'}
              </button>
            )}
            {enabled && (
              <button type="button" className="btn small" onClick={() => change(false)}>
                预览停用
              </button>
            )}
          </div>
        </>
      )}
    </section>
  )
}

export function LocalProxy(props: Directory) {
  const {
    local,
    snapshot: { node },
  } = useDashboard()
  if (!node.online || local.id !== node.id) return <Notice>请连接目标机器的本机控制台管理代理。</Notice>
  return (
    <>
      <p className="panel-note">
        代理只对显式使用它的命令生效。普通启动沿用原配置。更新或停用后，旧代理会话将失效。
        启用本身不会发起模型请求，后续使用可能产生费用。
      </p>
      <div className="grid min-w-0 grid-cols-1 gap-x-1 xl:grid-cols-2">
        {['codex', 'agy'].map((app) => (
          <AppProxy {...props} key={app} app={app} />
        ))}
      </div>
    </>
  )
}

function AppProxy({ app, ...props }: Directory & { app: string }) {
  const [query] = useReadEach<Status>('proxy.status', 'default', app)
  if (!query) return null
  if (query.isPending) return <Pending />
  const status = query.data
  if (
    query.error ||
    !status ||
    status.app !== app ||
    typeof status.enabled !== 'boolean' ||
    typeof status.ready !== 'boolean' ||
    status.enabled !== !!status.route ||
    (status.route && (status.route.app !== app || !status.route.adapter?.id || !status.route.adapter.version))
  )
    return <Notice>无法核实 {appName(app)} 本机代理配置，请刷新后再试。</Notice>
  return <RouteEditor status={status} {...props} />
}
