import { appName, findAction, type Action } from './contracts'
import { useDashboard, useReadEach } from './dashboard'
import type { Directory } from './ProviderTools'
import { AgentName, Badge, Notice, Pending, translate } from './ui'
import { command, Editor } from './proxy/Editor'
import { History } from './proxy/History'
import { RouteHealth, Selector } from './proxy/Policy'
import { FilterSummary } from './proxy/Filters'
import { pinned, pinnedFilters, validStatus, type Status } from './proxy/routes'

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

function RouteEditor({ status, people, items }: Directory & { status: Status }) {
  const { actions } = useDashboard()
  const { app, route, enabled, ready } = status
  const title = appName(app)
  const configure = findAction(actions, 'proxy.configure', app)
  const history = findAction(actions, 'proxy.history', app)
  const compare = findAction(actions, 'routing.compare', app)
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
  const canConfigure = configure?.capability.effect === 'write' && configure.app === app
  const hasHistory = history?.capability.effect === 'read' && history.app === app
  const canCompare =
    compare?.capability.effect === 'read' && compare.app === app && compare.plugin === 'routing-fixed'
  // Older hosts only support single-provider configuration.
  const fields = configure?.capability.input_schema?.properties
  const multiple = !!(fields?.alternatives && fields.allow_retry && fields.weight)
  const targets = pinned(route)
  const filters = pinnedFilters(route)
  // An applied change creates a new draft. Periodic health updates leave edits intact.
  const version = JSON.stringify([
    app,
    route?.generation,
    targets.map(({ route, weight }) => [
      route.provider_id,
      route.provider_revision,
      route.account_revision,
      weight,
    ]),
    route?.routing?.selector,
    route?.routing?.allow_retry,
    filters,
  ])
  return (
    <section
      aria-label={title + ' 本机代理'}
      className="grid min-w-0 grid-cols-1 content-start gap-3 border-t border-slate-200 px-5 py-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <AgentName app={app} />
        <Badge status={enabled ? (ready ? 'ready' : 'unavailable') : 'disabled'} />
      </div>
      {enabled && (route?.routing || multiple) && <Selector status={status} />}
      {targets.map(({ route: r, weight }, i) => {
        const active = people.find((a) => a.id === r.account_id && a.app === app)
        return (
          <div className="stack" key={r.provider_id}>
            <strong>
              {targets.length > 1 && (i ? '备选 ' + i + ' · ' : '主供应商 · ')}
              {r.name} · v{r.provider_revision} · {r.model}
              {targets.length > 1 && ' · 权重 ' + weight}
            </strong>
            <small>
              {translate(r.protocol)} · {r.base_url}
            </small>
            <small>
              账号 {active?.name || r.account_id} · v{r.account_revision}
            </small>
            <small>
              收发请求正文的协议插件 · {r.adapter.id} v{r.adapter.version}
            </small>
            {status.candidates && <RouteHealth status={status} route={r} />}
          </div>
        )
      })}
      {filters ? (
        <FilterSummary items={filters} />
      ) : (
        <Notice>无法核对所有候选的处理授权，请检查配置或停用代理。</Notice>
      )}
      {status.message && <div className="helper [overflow-wrap:anywhere]">{status.message}</div>}
      {enabled && ready && route && filters && (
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
      <Editor
        key={version}
        status={status}
        options={options}
        multiple={multiple}
        grants={filters}
        configure={canConfigure ? configure : undefined}
        compare={canCompare ? compare : undefined}
      />
      {hasHistory && <History action={history} providers={items} />}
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
  if (query.error || !status || !validStatus(status, app))
    return <Notice>无法核实 {appName(app)} 本机代理配置，请刷新后再试。</Notice>
  return <RouteEditor status={status} {...props} />
}
