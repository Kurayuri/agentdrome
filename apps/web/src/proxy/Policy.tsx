import { useState } from 'react'
import { useMutation } from '@tanstack/react-query'
import { appName, type Action, type Snapshot } from '../contracts'
import { useDashboard } from '../dashboard'
import { management } from '../pluginManagement'
import { Notice, time } from '../ui'
import {
  comparisonInput,
  comparisonRows,
  evidence,
  policyName,
  type Choice,
  type Route,
  type Status,
} from './routes'

export function RouteHealth({ status, route }: { status: Status; route: Route }) {
  const now = Math.floor(Date.now() / 1000)
  const data = evidence(status, route.provider_id, route.provider_revision, now)
  if (!data) return <small>健康状态与额度未知</small>
  const health = { healthy: '健康', unknown: '健康状态未知', unhealthy: '健康检查异常' }
  return (
    <small>
      {health[data.health]}
      {data.failures > 0 && ' · 连续失败 ' + data.failures + ' 次'}
      {data.last_failure_at != null && ' · 末次失败 ' + time(data.last_failure_at)}
      {data.blocked_until && data.blocked_until > now ? ' · 熔断至 ' + time(data.blocked_until) : ''}
      {' · '}
      {data.quota_percent == null
        ? '剩余额度未知'
        : '剩余 ' + data.quota_percent + '%（' + time(data.quota_at ?? undefined) + '）'}
    </small>
  )
}

// Discover private selectors only for a host-managed, application-scoped binding.
// The browser never invokes routing.select or installs a plugin.
export function availablePolicies(snapshot: Snapshot, app: string) {
  const candidates = (snapshot.plugins ?? []).filter(
    ({ enabled, status, manifest: m }) =>
      enabled &&
      status === 'ready' &&
      m.protocol === 1 &&
      (!m.apps.length || m.apps.includes(app)) &&
      (!m.instances.length || m.instances.includes('default')) &&
      m.capabilities.some(
        (cap) =>
          cap.id === 'routing.select' &&
          cap.visibility === 'private' &&
          cap.version === 1 &&
          cap.effect === 'read',
      ),
  )
  const binding = (snapshot.bindings ?? [])
    .filter(
      (b) =>
        b.capability === 'routing.select' &&
        (!b.app || b.app === app) &&
        (!b.instance || b.instance === 'default'),
    )
    .sort((a, b) => b.app.length - a.app.length || b.instance.length - a.instance.length)[0]

  const selected = binding?.plugin ?? (candidates.length === 1 ? candidates[0].manifest.id : undefined)
  return { candidates, selected, explicit: !!binding }
}

export function PolicyBinding({
  app,
  options,
}: {
  app: string
  options: ReturnType<typeof availablePolicies>
}) {
  const { launch } = useDashboard()
  const [selection, select] = useState('')
  const { candidates, selected, explicit } = options
  if (!candidates.length) return null
  const chosen = candidates.find((p) => p.manifest.id === selection)
  const name = appName(app)
  return (
    <details className="rounded-md bg-slate-50 px-3 py-2">
      <summary className="text-sm font-medium [overflow-wrap:anywhere]">
        应用策略绑定 · {selected || '待选择'}
        {selected && !explicit && '（自动）'}
      </summary>
      <div className="grid min-w-0 gap-2 pt-2">
        <small>
          仅配置主供应商时始终固定发送。固定策略不会使用备选。 可在本机安装并启用其他受信任的策略插件。
        </small>
        <label className="field min-w-0">
          {name} 路由策略
          <select
            className="w-full"
            value={chosen?.manifest.id ?? ''}
            onChange={(e) => select(e.target.value)}
          >
            <option value="">选择已启用的策略</option>
            {candidates.map(({ manifest: m }) => (
              <option key={m.id} value={m.id}>
                {m.name} · {m.id} v{m.version}
              </option>
            ))}
          </select>
        </label>
        <small>策略只接收候选引用和路由信号。切换后，多供应商代理需要重新预览并确认配置。</small>
        <div>
          <button
            type="button"
            className="btn small"
            disabled={!chosen || (explicit && chosen.manifest.id === selected)}
            onClick={() =>
              chosen &&
              launch(
                management('bind', '切换 ' + name + ' 路由策略', {
                  capability: 'routing.select',
                  app,
                  instance: 'default',
                  plugin: chosen.manifest.id,
                }),
              )
            }
          >
            预览切换策略
          </button>
        </div>
      </div>
    </details>
  )
}

export function Selector({ status }: { status: Status }) {
  const routing = status.route?.routing
  if (!routing) return <small>固定供应商 · 不重试</small>
  const { selector } = routing
  return (
    <div className="stack">
      <strong>
        {policyName(selector.id.replace(/^routing-/, ''))} · {routing.allow_retry ? '允许安全重试' : '不重试'}
      </strong>
      <small>
        {selector.id} v{selector.version}
      </small>
      {selector.digest && <small className="mono">内容摘要 · {selector.digest}</small>}
    </div>
  )
}

export function Compare({
  action,
  choices,
  status,
  retry,
}: {
  action: Action
  choices: Choice[]
  status: Status
  retry: boolean
}) {
  const { api, local } = useDashboard()
  const [session, setSession] = useState(false)
  const compare = useMutation({
    retry: false,
    gcTime: 0,
    mutationFn: async () => {
      const input = comparisonInput(status, choices, retry, session)
      const result = await api.read(local.id, action, input, new AbortController().signal)
      return comparisonRows(result, choices)
    },
  })
  return (
    <div className="grid min-w-0 gap-2 rounded-md bg-slate-50 px-3 py-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button
          type="button"
          className="btn small"
          disabled={compare.isPending}
          onClick={() => compare.mutate()}
        >
          {compare.isPending ? '正在比较…' : '离线比较策略'}
        </button>
        <label className="check-field text-sm">
          <input
            type="checkbox"
            checked={session}
            disabled={compare.isPending}
            onChange={(e) => {
              setSession(e.target.checked)
              compare.reset()
            }}
          />
          模拟固定会话
        </label>
      </div>
      <small>
        按当前候选和已知状态比较首次选择，不访问供应商、不改绑定。
        {session ? '会话键由示例生成。' : '权重策略按有效权重排序，实际调度还会考虑请求或会话。'}
      </small>
      {compare.isError && <Notice>无法核对离线比较结果，请检查候选与插件版本。</Notice>}
      {compare.data?.map(({ policy, ranked, excluded, reason }) => (
        <div key={policy} className="stack border-t border-slate-200 pt-2">
          <strong>
            {policy} · {ranked[0]?.name ?? '停止'}
          </strong>
          <small>{reason}</small>
          {ranked.length > 1 && <small>顺序 · {ranked.map((p) => p.name).join(' → ')}</small>}
          {excluded.map(({ name, reason }, i) => (
            <small key={i}>
              排除 {name} · {reason}
            </small>
          ))}
        </div>
      ))}
    </div>
  )
}
