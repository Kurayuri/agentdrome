import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { RefreshCw } from 'lucide-react'
import { applicationIds, appName, optionalCollector } from '../../applications'
import { useDashboard } from '../../dashboard'
import { Empty, Notice, Panel, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Observations, Receipt, type Result } from './Observations'
import { Targets } from './Targets'

interface Collector {
  id: string
  builtin: boolean
}

interface Sources {
  node: string
  app: string
  generation: number
  sync: boolean
  usage: Collector | null
  native: Collector | null
  targets: boolean
  query: boolean
  record: boolean
  health: {
    pending: number
    paused: number
    staged: number
    quarantined: number
    usage: {
      last_success?: number
      failed: boolean
      review_required: boolean
      remaining?: number
      deferred?: number
      has_more?: boolean
      scanning?: boolean
    }
  } | null
}

const permits = (scopes: string[] | undefined, grant: string, app: string) =>
  !scopes || scopes.includes(grant) || scopes.includes(grant + ':' + app)

function sourceName(source: Collector | null) {
  if (!source) return '无可用绑定'
  return source.id + (source.builtin ? ' · 内置' : ' · 外部插件')
}

function Manual({ data, execute }: { data: Sources; execute: (id: string) => void }) {
  const { allowed, scopes } = useControl()
  const { health, app, native, usage } = data
  const option = optionalCollector(app, usage?.id)
  const scan = allowed('refresh.usage') && permits(scopes, 'refresh.usage', app)
  const measure = allowed('refresh.native') && permits(scopes, 'refresh.record', app)
    && permits(scopes, 'refresh.network', app)
  return (
    <div className="stack">
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="grid min-w-0 content-between gap-2 rounded-xl border border-slate-200 p-4">
          <strong>本机用量</strong>
          <small>{sourceName(usage)} {option && (option === 'single' ? '· 单应用来源' : '· 组合来源')}</small>
          <small>按现有游标读取会话计量，不查询配额。上次成功 {time(health?.usage.last_success)}</small>
          {health?.usage.review_required ? <Notice>采集器已变更，请先在目标核对旧账。</Notice> :
            health?.usage.failed && <Notice>上次扫描未完成，请核对采集状态。</Notice>}
          {health?.usage.has_more && <small>还有待采集用量 · 剩余 {health.usage.remaining ?? '未知'}</small>}
          <button className="btn" disabled={!data.sync || !usage || !scan || health?.usage.review_required}
            onClick={() => execute('refresh.usage')}>扫描用量并入账</button>
          {!scan && <small>需要本应用的用量扫描权限。</small>}
        </div>
        <div className="grid min-w-0 content-between gap-2 rounded-xl border border-slate-200 p-4">
          <strong>当前原生登录</strong>
          <small>{sourceName(native)}</small>
          <small>查询目标客户端当前登录的配额，可能联网。无稳定身份的读数仅在观测历史中显示。</small>
          <button className="btn" disabled={!data.sync || !native || !measure}
            onClick={() => execute('refresh.native')}>同步原生配额并入账</button>
          {!measure && <small>需要本应用的配额联网和入账权限。</small>}
        </div>
      </div>
      {health ? <small>待传 {health.pending - health.paused} · 暂停 {health.paused} · 暂存 {health.staged} · 隔离 {health.quarantined}
        {health.usage.deferred != null && ' · 延后扫描 ' + health.usage.deferred}</small> :
        <Notice>当前无法核对本机采集队列。</Notice>}
      {!data.sync && <Notice>本机未选用受支持的同步与账本组件，手动同步不可用。</Notice>}
    </div>
  )
}

function Application({ app }: { app: string }) {
  const { node, local, query, scopes, epoch, preview, allowed } = useControl()
  const [receipt, setReceipt] = useState<Result>()
  const [history, setHistory] = useState(false)
  const [readback, resetFilters] = useState(0)
  const source = useQuery({
    queryKey: ['management', local.id, node.id, 'refresh.sources', app, scopes],
    queryFn: async ({ signal }) => {
      const data = await query<Sources>('refresh.sources', { app }, signal)
      if (data?.app !== app || data.node !== node.id || !Number.isSafeInteger(data.generation)
        || ![data.sync, data.targets, data.query, data.record].every(v => typeof v === 'boolean')
        || ![data.usage, data.native].every(v => v === null || (v && typeof v.id === 'string' && typeof v.builtin === 'boolean'))
        || (data.health && !data.health.usage)) throw new Error('来源信息不完整')
      return data
    },
    refetchOnWindowFocus: false, retry: false, staleTime: 0, gcTime: 0,
  })
  const data = source.data
  function execute(id: string, input = {}) {
    if (!data || source.error || source.isFetching) return
    setReceipt(undefined)
    void preview(id, { app, generation: data.generation, ...input }, result => {
      if (result?.app !== app) return
      setReceipt({ action: id, value: result })
      if (id === 'refresh.native' || id === 'refresh.record') {
        setHistory(id === 'refresh.native')
        resetFilters(key => key + 1)
      }
    })
  }
  const network = allowed('refresh.query') && permits(scopes, 'refresh.network', app)
  const record = allowed('refresh.record') && permits(scopes, 'refresh.record', app) && network
  return (
    <>
      {source.error ? <Notice>{managementError(source.error)} 请重新读取来源。</Notice> :
        !data ? <Pending /> : (
          <fieldset className="grid min-w-0 gap-4" disabled={source.isFetching}>
            <Manual data={data} execute={execute} />
            {data.targets && allowed('refresh.targets') &&
              <Targets key={epoch + ':' + data.generation} app={app} generation={data.generation}
                network={network && data.query} record={record && data.record} execute={execute} />}
          </fieldset>
        )}
      {receipt && <Receipt receipt={receipt} />}
      {allowed('refresh.status') && <Observations key={readback} app={app} history={history} setHistory={setHistory} />}
    </>
  )
}

export function Refresh() {
  const { actions } = useDashboard()
  const { local, node, scopes, allowed, refresh } = useControl()
  const apps = applicationIds(actions).filter(app => permits(scopes, 'refresh.read', app))
  const [selected, choose] = useState('')
  const app = apps.includes(selected) ? selected : apps[0]
  if (!allowed('refresh.sources') || !app) return <Empty title="目标未授权读取用量与配额" />
  return (
    <Panel title="用量与配额" label="用量与配额" extra={
      <button className="btn" onClick={refresh}><RefreshCw size={14} />回读本地记录</button>}>
      <div className="stack">
        <div className="flex flex-wrap items-end justify-between gap-3">
          <label className="field">采集应用
            <select value={app} onChange={e => choose(e.target.value)}>
              {apps.map(id => <option key={id} value={id}>{appName(id)}</option>)}
            </select>
          </label>
          <small>{node.name} · 所选应用包含全部实例 · 手动操作不会修改定时计划</small>
        </div>
        <Application key={JSON.stringify([local.id, node.id, app, scopes])} app={app} />
      </div>
    </Panel>
  )
}
