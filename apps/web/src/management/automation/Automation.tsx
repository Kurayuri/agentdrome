import { useState, type FormEvent } from 'react'
import { useQuery } from '@tanstack/react-query'
import { RefreshCw } from 'lucide-react'
import { NotificationSettings } from '../../Notifications'
import { ProbeLog, Schedules } from '../../ProbeJobs'
import { probeState, checks, type ProbeJob, type ProbeKind } from '../../probes'
import { Empty, Notice, Panel, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Check } from './Check'

function Editor({ job }: { job: ProbeJob }) {
  const { allowed, preview } = useControl()
  const { kind, plan } = job
  const [model, change] = useState(plan?.model ?? '')
  const [paid, consent] = useState(false)
  const [warning, note] = useState('')
  const arm = allowed('probes.arm')
  const run = plan && allowed('probes.run')

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!arm || !paid) return
    const values = new FormData(event.currentTarget)
    const cost = Number(values.get('cost'))
    const daily = Number(values.get('budget'))
    if (!/^[a-z0-9][a-z0-9._-]{0,159}$/i.test(model.trim()) || model.includes('..') || /^sk-/i.test(model.trim())) {
      note('请填写有效的模型标识，不含空格、路径或密钥。')
      return
    }
    if (cost > daily) { note('每日预算不能低于单次预扣。'); return }
    note('')
    consent(false)
    void preview('probes.arm', { paid, config: {
      kind, model: model.trim(), every: Number(values.get('every')), max_runs: Number(values.get('runs')),
      cost_microusd: cost, daily_microusd: daily,
    } })
  }

  return <form onSubmit={submit} className="local-form">
    <strong>{checks[kind].name} · {plan ? '已授权 ' + plan.model : '尚未授权'}</strong>
    <p className="helper">{kind === 'kicker' ?
      '只有最近五分钟的配额观测出现新的空闲窗口时，才允许发出一次简短请求。' :
      '授权后将定期运行目标节点的检测程序，通过 Codex 采样并判读模型指纹。'}
      计划只对目标节点的默认订阅生效。委托发生变化后，中心批准的计划需要重新核准。
    </p>
    {arm && <>
      <div className="grid min-w-0 gap-3 sm:grid-cols-2">
        <label className="field">探测模型
          <input value={model} onChange={e => { change(e.target.value); consent(false) }}
            autoComplete="off" required maxLength={160} placeholder="输入完整模型标识" />
        </label>
        {([
          ['every', '最短间隔（秒）', 60, 86400, plan?.every ?? 3600],
          ['runs', '每日最多次数', 1, 1440, plan?.maxRuns ?? 1],
          ['cost', '单次预扣（微美元）', 1, 1e12, plan?.cost ?? 10000],
          ['budget', '每日预算（微美元）', 1, 1e12, plan?.budget ?? 10000],
        ] as const).map(([name, label, min, max, value]) =>
          <label className="field" key={name}>{label}
            <input name={name} type="number" min={min} max={max} required step={1} defaultValue={value}
              onChange={() => consent(false)} />
          </label>)}
      </div>
      <small>100 万微美元等于 1 美元。预扣按 UTC 日计算，失败或中断不退回。上游仍按实际用量收费。</small>
      {warning && <Notice>{warning}</Notice>}
    </>}
    {(arm || run) && <label className="check-field">
      <input type="checkbox" checked={paid} onChange={event => consent(event.target.checked)} />
      我允许该节点联网并使用可能付费的模型请求
    </label>}
    <div className="flex flex-wrap gap-2">
      {arm && <button type="submit" className="btn primary" disabled={!paid || !model.trim()}>预演定时探测</button>}
      {run && <button type="button" className="btn" disabled={!paid} onClick={() => {
        consent(false)
        void preview('probes.run', { kind, paid })
      }}>按已授权计划检查一次</button>}
      {plan && allowed('probes.disarm') && <button type="button" className="btn"
        onClick={() => void preview('probes.disarm', { kind })}>停止后续探测</button>}
    </div>
    {run && <small>立即检查使用上方已授权的模型和预算。编辑表单后需单独核准新计划才生效。</small>}
  </form>
}

function Probes() {
  const { query, node, allowed } = useControl()
  const [kind, setKind] = useState<ProbeKind>('kicker')
  const status = useQuery({
    queryKey: ['management', node.id, 'probes'],
    enabled: allowed('probes.status'), staleTime: 0, gcTime: 0, retry: false,
    queryFn: async ({ signal }) => {
      const state = probeState(await query('probes.status', {}, signal))
      if (!state) throw new Error('目标返回的计划不完整。')
      return state
    },
    refetchInterval: ({ state }) => state.error ? false :
      state.data?.history.some(item => item.finished === null) ? 1500 :
        state.data?.jobs.some(job => job.plan) ? 5000 : false,
  })
  if (!allowed('probes.status')) return <Empty title="目标未授权查看探测计划" />
  const data = status.isSuccess && status.data
  const job = data && data.jobs.find(item => item.kind === kind)
  return <Panel title="模型探测" label="模型探测" extra={
    <button className="btn small" onClick={() => void status.refetch()} disabled={status.isFetching}>
      <RefreshCw size={14} />刷新探测状态
    </button>}>
    <div className="local-form">
      {status.error && <Notice>{managementError(status.error)}</Notice>}
      {status.isPending && <Pending />}
      {data && job && <>
        <small>{node.name} · 默认 Codex 订阅 · 读取于 {time(status.dataUpdatedAt / 1000)}</small>
        <Schedules jobs={data.jobs} managed />
        <ProbeLog events={data.history} />
        <div className="tabs" aria-label="选择检查器">
          {(['kicker','lmfpd'] as const).map(key => <button key={key}
            aria-pressed={kind === key} onClick={() => setKind(key)}>{checks[key].name}</button>)}
        </div>
        <Check kind={kind} key={kind} />
        <Editor job={job} key={JSON.stringify([kind, job.plan])} />
      </>}
    </div>
  </Panel>
}

export function Automation() {
  const { allowed, node } = useControl()
  return <div className="grid min-w-0 gap-4" key={node.id}>
    <Probes />
    <NotificationSettings remoteGranted={allowed('notifications.status')} />
  </div>
}
