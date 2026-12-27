import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { RefreshCw } from 'lucide-react'
import { findAction } from './contracts'
import { useDashboard } from './dashboard'
import { checks, probeState, type ProbeEvent, type ProbeJob, type ProbeKind } from './probes'
import { Notice, Pending, Table, number, time } from './ui'
import { Pages, pageSize } from './UsagePages'
import './probes.css'

const money = new Intl.NumberFormat('en-US', {
  style: 'currency',
  currency: 'USD',
  minimumFractionDigits: 2,
  maximumFractionDigits: 6,
})
const usd = (value: number) => money.format(value / 1_000_000)
const observed = (value: number | null) => value === null ? '暂无记录' : time(value)

function Reader({ kind }: { kind: ProbeKind }) {
  const { snapshot, actions } = useDashboard()
  const plugin = snapshot.plugins.find((p) => p.builtin && p.manifest.id === kind)
  const action = findAction(actions, checks[kind].capability, 'codex')
  if (plugin && !plugin.enabled) return <small>只读插件已停用</small>
  const available =
    plugin?.status === 'ready' &&
    action?.plugin === kind &&
    action.app === 'codex' &&
    action.capability.effect === 'read' &&
    action.capability.visibility === 'local'
  return <small>{available ? '只读插件可用' : '只读插件不可用'}</small>
}

export function Schedules({ jobs, managed = false }: { jobs: ProbeJob[]; managed?: boolean }) {
  return (
    <Table columns={[managed ? '目标检查' : '本机检查', '模型请求计划', '今日预扣 · UTC', '检查与尝试']}>
      {jobs.map(({ kind, plan, runs, reserved, checked, attempted, next }) => (
        <tr key={kind}>
          <td className="wrap">
            <div className="stack">
              <strong>{checks[kind].name} · {checks[kind].title}</strong>
              {!managed && <Reader kind={kind} />}
            </div>
          </td>
          <td className="wrap">
            <div className="stack">
              <span className={'badge ' + (plan ? 'wait' : 'mute')}>{plan ? '已授权' : '未授权'}</span>
              {plan && (
                <>
                  <strong className="mono">{plan.model}</strong>
                  <small>最短间隔 {number(plan.every)} 秒</small>
                  <small>单次预扣 {usd(plan.cost)}</small>
                </>
              )}
            </div>
          </td>
          <td className="wrap">
            <div className="stack">
              <span>尝试 {number(runs)}{plan && ' / ' + number(plan.maxRuns)} 次</span>
              <span>预扣 {usd(reserved)}{plan && ' / ' + usd(plan.budget)}</span>
            </div>
          </td>
          <td className="wrap">
            <div className="stack">
              <span>上次检查 · {observed(checked)}</span>
              <small>上次尝试 · {observed(attempted)}</small>
              <small>下次检查 · {plan ? next === null ? '待首次检查' : time(next) : '未安排'}</small>
            </div>
          </td>
        </tr>
      ))}
    </Table>
  )
}

export function ProbeLog({ events }: { events: ProbeEvent[] }) {
  const [show, setShow] = useState(false)
  const [offset, setOffset] = useState(0)
  const start = offset < events.length ? offset : 0
  if (!events.length) return <small>暂无探测记录</small>
  return (
    <div>
      <button className="link" aria-expanded={show} onClick={() => setShow(!show)}>
        {show ? '收起探测记录' : '查看探测记录'} · {events.length} 条
      </button>
      {show && (
        <>
          <Table columns={['任务', '开始与结束', '结果', '本机预扣']}>
            {events.slice(start, start + pageSize).map((item) => (
              <tr key={item.id}>
                <td>{checks[item.kind].name}</td>
                <td>
                  <div className="stack">
                    <span>{time(item.started)}</span>
                    <small>{item.finished === null ? '未报告结束时间' : time(item.finished)}</small>
                  </div>
                </td>
                <td className="wrap">
                  <div className="stack">
                    <span>{item.status}</span>
                    {item.reason && <small>{item.reason}</small>}
                  </div>
                </td>
                <td>{usd(item.reserved)}</td>
              </tr>
            ))}
          </Table>
          <Pages offset={start} more={start + pageSize < events.length} onChange={setOffset} />
        </>
      )}
    </div>
  )
}

function Instructions() {
  const [kind, setKind] = useState<ProbeKind>('kicker')
  return (
    <details className="probe-guide">
      <summary>本机终端操作说明</summary>
      <h3>只读检查</h3>
      <p>
        在对应机器上使用相同的状态目录。两个插件可在「插件管理」分别启停。只读检查不刷新配额，也不调用模型。
      </p>
      <pre>agentdrome probes status</pre>
      <p>Kicker 检查本机最近的订阅额度观测，核对是否出现新的空闲窗口。</p>
      <pre>agentdrome probes window</pre>
      <p>
        lmfpd 从标准输入判读已有报告。以 JSON 提供 <code>requested_model</code> 和 <code>report</code>，
        请先去掉凭据、路径、提示词和输出原文。指纹结论仅供参考。
      </p>
      <pre>agentdrome invoke lmfpd.inspect --app codex --input -</pre>
      <h3>授权模型请求</h3>
      <p>
        授权仅适用于本机 Codex 默认订阅，持续至主动撤销。常驻服务会按计划检查，符合条件时可能联网并消耗额度。
        暂停定时采集或停用只读插件不会撤销此授权。
      </p>
      <label className="field">
        查看命令示例
        <select value={kind} onChange={(event) => setKind(event.target.value === 'lmfpd' ? 'lmfpd' : 'kicker')}>
          <option value="kicker">Kicker</option>
          <option value="lmfpd">lmfpd</option>
        </select>
      </label>
      <p>
        {kind === 'kicker'
          ? 'Kicker 仅在最近 5 分钟的订阅观测显示新的未用窗口时，才会尝试用 Codex 发出简短请求。'
          : 'lmfpd 会按计划运行本机检测程序，通过 Codex 采样并判读指纹，无需等待新的额度窗口。'}
      </p>
      <p>
        下方仅预演。替换模型 ID，自行设定最短间隔（60 至 86,400 秒）、每日次数（1 至 1,440 次）、单次和每日预扣上限。
        金额参数以微美元计，1 美元 = 1,000,000 微美元。
      </p>
      <pre>{`agentdrome probes arm ${kind} --model MODEL_ID --every 3600 --max-runs 2 --cost-microusd 10000 --daily-microusd 20000`}</pre>
      <p>
        核对本机身份、程序、模型、频率和预算。确认后需在本机重跑，并用 <code>--expect</code> 传入本次预演的{' '}
        <code>plan_sha256</code>，同时显式指定 <code>--allow-model-requests</code> 和 <code>--apply</code>。
      </p>
      <h3>撤销所选计划</h3>
      <pre>{`agentdrome probes disarm ${kind} --apply`}</pre>
      <p>只停止后续请求。已发起的任务、当日预扣和已使用窗口的记录保留。</p>
    </details>
  )
}

function ProbeStatus() {
  const { api, local } = useDashboard()
  const query = useQuery({
    queryKey: ['local', local.id, 'probes'],
    queryFn: async ({ signal }) => {
      const reply = await api.local({ action: 'probes' }, signal)
      const result = reply.status === 'ok' && probeState(reply.result)
      if (!result) throw new Error('无法核实本机探测状态')
      return result
    },
    retry: false,
    gcTime: 0,
    refetchInterval: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  })
  return (
    <div className="delivery-section probe-status">
      <div className="probe-toolbar">
        <p className="muted">
          本机 Codex 默认订阅。模型请求计划默认关闭，授权后常驻服务可能联网并消耗额度。网页只读取本机状态。
        </p>
        <button className="btn small" disabled={query.isFetching} onClick={() => void query.refetch()}>
          <RefreshCw className={query.isFetching ? 'spin' : ''} /> 刷新探测状态
        </button>
      </div>
      {query.isPending ? (
        <Pending />
      ) : query.error ? (
        <Notice>无法核实本机探测状态。旧版宿主可能不支持，请在本机终端检查版本和计划。</Notice>
      ) : (
        <>
          <Schedules jobs={query.data.jobs} />
          <small>
            次数和预算按各计划的 UTC 自然日统计，时间按本地时区显示。下次检查不保证发起请求。
            按声明的单次上限在本机预扣，失败和中断不退回。预扣不代表上游账单，也不能限制上游实际收费。
          </small>
          <ProbeLog events={query.data.history} />
        </>
      )}
      {query.isSuccess && <Instructions />}
    </div>
  )
}

export function ProbeJobs() {
  const { local, snapshot, openManagement } = useDashboard()
  const [open, setOpen] = useState(false)
  if (openManagement) return <section className="panel delivery" aria-label="本机模型探测">
    <button className="delivery-open" onClick={() => openManagement('automation')}>
      模型探测 <small>查看 {snapshot.node.name} 的检测与通知</small>
    </button>
  </section>
  if (snapshot.node.id !== local.id || !local.online) return null
  return (
    <section className="panel delivery" aria-label="本机模型探测">
      <button className="delivery-open" aria-expanded={open} onClick={() => setOpen(!open)}>
        本机模型探测 <small>{open ? '收起' : '查看 Kicker 与 lmfpd'}</small>
      </button>
      {open && <ProbeStatus />}
    </section>
  )
}
