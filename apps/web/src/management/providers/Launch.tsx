import { useState } from 'react'
import { Play } from 'lucide-react'
import type { Caller } from '../../callers/policy'
import type { Status } from '../../proxy/routes'
import { Notice, Pending, number } from '../../ui'
import { catalog, type List } from '../instances/types'
import { managementError } from '../review'
import { useAccess, useCallers, useRead, type App, type SaveNotice } from './data'

type Route = NonNullable<Status['route']>
interface Props { app: App; route: Route; note: SaveNotice }

function fits(caller: Caller, route: Route) {
  return caller.enabled && !caller.clock_skew && caller.remaining > 0 &&
    caller.models.includes(route.model) && caller.providers.some(p =>
      p.id === route.provider_id && p.revision === route.provider_revision)
}

function Limits({ app, route, callers }: { app: App; route: Route; callers: Caller[] }) {
  const { allowed, preview } = useAccess(app)
  const [edit, select] = useState<Caller | null>()
  const validName = /^[A-Za-z0-9][A-Za-z0-9._\-]{0,95}$/
  return (
    <div className="grid min-w-0 gap-3 border-t border-slate-200 pt-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <strong>代理调用限额</strong>
        {allowed('providers.caller') && <button className="btn small" onClick={() => select(null)}>新增调用方</button>}
      </div>
      {callers.map(c => <div role="group" aria-label={c.caller} className="flex flex-wrap items-center justify-between gap-2" key={c.caller}>
        <div className="stack">
          <strong>{c.caller} · 修订 {c.revision} · {!c.enabled ? '已撤销' : fits(c, route) ? '可用' : '当前不可用'}</strong>
          <small>并发 {number(c.active)} / {number(c.concurrency)} · 今日已尝试 {number(c.used)} / {number(c.daily_budget)}
            {' · '}{c.models.join('、')}</small>
          <small>{c.providers.map(p => p.id.slice(0, 8) + ' · 修订 ' + p.revision).join('、')}</small>
        </div>
        <div className="flex flex-wrap gap-2">
          {allowed('providers.caller') && <button className="link" onClick={() => select(c)}>调整限额</button>}
          {allowed('providers.revoke') && c.enabled &&
            <button className="link danger" onClick={() => void preview('providers.revoke',
              { app, caller: c.caller, revision: c.revision })}>撤销调用方</button>}
        </div>
      </div>)}
      {edit !== undefined && allowed('providers.caller') &&
        <form key={edit?.caller ?? 'new'} className="grid min-w-0 gap-3 rounded-xl bg-slate-50 p-4 sm:grid-cols-3"
          aria-label="设置调用限额" onSubmit={event => {
            event.preventDefault()
            const form = new FormData(event.currentTarget)
            const caller = String(form.get('caller'))
            if (!validName.test(caller)) return
            void preview('providers.caller', { app, generation: route.generation, caller, revision: edit?.revision ?? 0,
              concurrency: Number(form.get('concurrency')), daily_budget: Number(form.get('daily_budget')) })
          }}>
          <label className="field min-w-0">调用方 ID
            <input name="caller" defaultValue={edit?.caller} readOnly={!!edit} required maxLength={96}
              pattern={validName.source} title="英文字母或数字开头，可含点、下划线和连字符" />
          </label>
          <label className="field min-w-0">并发上限
            <input name="concurrency" type="number" defaultValue={edit?.concurrency ?? 1} required min={1} max={64} />
          </label>
          <label className="field min-w-0">每日尝试次数
            <input name="daily_budget" type="number" defaultValue={edit?.daily_budget} required min={1} max={1_000_000} />
          </label>
          <small className="sm:col-span-3">按 UTC 日计数。确认后只允许使用当前路由核准的模型和供应商版本，已使用次数不会重置。</small>
          <div className="flex flex-wrap justify-end gap-2 sm:col-span-3">
            <button className="btn" type="button" onClick={() => select(undefined)}>放弃编辑</button>
            <button className="btn primary">预览调用限额</button>
          </div>
        </form>}
    </div>
  )
}

function Process({ route, note, callers }: Props & { callers: Caller[] }) {
  const { actions, allowed, local, node, preview } = useAccess('codex')
  const available = allowed('instances.list') && ['providers.start', 'instances.start'].every(
    id => actions.some(a => a.id === id && a.allowed))
  const list = useRead<List>('instances.list', { app: 'codex' }, value => !!catalog(value), available)
  const [instance, pick] = useState('')
  const [selection, select] = useState('')
  const remote = node.id !== local.id
  if (!available) return <small>需要同时授权查看实例、控制实例和按次代理启动。</small>
  if (list.error) return <Notice>{managementError(list.error)}</Notice>
  if (!list.data) return <Pending />
  const eligible = callers.filter(c => fits(c, route))
  const caller = eligible.find(c => c.caller === selection)
  const ready = list.data.instances.filter(i => !i.run?.running && i.mode === 'interactive' &&
    allowed('instances.start', i.id) && allowed('providers.start', i.id))
  const active = list.data.instances.filter(i => i.run?.running && i.run.proxy)
  return (
    <div className="grid min-w-0 gap-3 rounded-xl border border-slate-200 p-4">
      <strong>仅本次经代理启动</strong>
      <small>从已创建的交互式 Codex 实例启动，使用独立临时目录和 {route.model}。通过「受管实例」连接、发送或停止。停止后普通启动沿用原账号。</small>
      {active.map(i => <div role="status" key={i.id} className="management-ok">
        {i.name} · 代理进程运行中 · PID {i.run?.pid} · {i.run?.model}
      </div>)}
      {!ready.length ? <small>没有可启动的交互式实例。请核对该实例的控制与代理授权，或到「受管实例」创建或停止实例。</small> :
        <div className="grid min-w-0 gap-3 sm:grid-cols-2">
          <label className="field min-w-0">交互式实例
            <select value={instance} onChange={e => pick(e.target.value)}>
              <option value="">选择待启动实例</option>
              {ready.map(item => <option value={item.id} key={item.id}>{item.name} · {item.workspace}</option>)}
            </select>
          </label>
          <label className="field min-w-0">本次调用方
            <select value={selection} onChange={e => select(e.target.value)}>
              <option value="">请选择调用限额</option>
              {eligible.map(c => <option value={c.caller} key={c.caller}>{c.caller} · 剩余 {number(c.remaining)} 次</option>)}
              {!remote && <option value="@local">本机管理员 · 不使用调用方限额</option>}
            </select>
          </label>
          {remote && !eligible.length && <small>中心启动需要目标已核准的调用方。请先登记当前路由的调用限额。</small>}
          <button className="btn primary justify-self-end sm:col-span-2"
            disabled={!ready.some(i => i.id === instance) || !caller && (remote || selection !== '@local')}
            onClick={() => {
              note('')
              void preview('providers.start', { app: 'codex', instance, generation: route.generation,
                caller: caller && { caller: caller.caller, revision: caller.revision } },
              () => note('已核验客户端配置。请到「受管实例」连接输出或停止此进程。'))
            }}>
            <Play size={15} />按次代理启动
          </button>
        </div>}
    </div>
  )
}

export function Launch(props: Props) {
  const result = useCallers(props.app)
  if (result.error) return <Notice>{managementError(result.error)}</Notice>
  if (!result.data) return <Pending />
  const { app, route } = props
  const { callers } = result.data
  return <>
    <Limits app={app} route={route} callers={callers} />
    {app !== 'codex' || route.protocol !== 'responses' ?
      <small>当前只支持经 Responses 协议启动受管 Codex 交互实例。其他协议不会自动转换。</small> :
      route.routing?.allow_retry ? <Notice>请先核准不自动重试的路由。</Notice> :
        <Process {...props} callers={callers} />}
  </>
}
