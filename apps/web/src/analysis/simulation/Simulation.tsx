import { useEffect, useRef, useState } from 'react'
import { Play } from 'lucide-react'
import { appName, type Action } from '../../contracts'
import { useDashboard } from '../../dashboard'
import { Notice, Panel, Table } from '../../ui'
import { available, batch, reason, report, sample, strategy, type Client } from './comparison'
import './simulation.css'

type Result = { plans: ReturnType<typeof report>; requests: ReturnType<typeof batch>['requests'] }

function Decisions({ plans, requests }: Result) {
  const [step, choose] = useState(0)
  const [focus, select] = useState(2)
  const plan = plans[focus]
  const selected = plan.decisions[step]
  return (
    <>
      <Panel title="策略对照" label="策略对照">
        <Table
          columns={['策略', '选中 / 停止', '切换次数', '已知费用小计（USD）', '缺价请求', '额度不足 / 未知']}
        >
          {plans.map((p) => (
            <tr key={p.policy}>
              <td>
                <strong>{strategy[p.policy]}</strong>
              </td>
              <td>
                {p.selected} / {p.stopped}
              </td>
              <td>{p.switches}</td>
              <td>{p.selected ? (p.subtotal ?? '未计价') : '—'}</td>
              <td>{p.unknown}</td>
              <td>
                {p.over} / {p.quotaUnknown}
              </td>
            </tr>
          ))}
        </Table>
        <p className="panel-note">
          {plans.some((p) => p.unknown > 0) ? '部分请求缺价，小计不包含这些请求。' : ''}
          费用只反映模拟输入。各策略的选中请求数和价格覆盖可能不同。
        </p>
      </Panel>
      <Panel
        title="逐次选路"
        label="逐次选路"
        className="simulation-details"
        extra={
          <label className="report-select">
            合成请求
            <select value={step} onChange={(e) => choose(Number(e.target.value))}>
              {requests.map((q, i) => (
                <option key={i} value={i}>
                  第 {i + 1} 次 · {reason(q.intent)} · {q.model}
                </option>
              ))}
            </select>
          </label>
        }
      >
        <Table columns={['策略', '选中模型', '估算费用（USD）', '决定因素', '核对']}>
          {plans.map((p, i) => {
            const decision = p.decisions[step]
            return (
              <tr key={p.policy}>
                <td>{strategy[p.policy]}</td>
                <td>{decision.route ? '#' + decision.route.id + ' · ' + decision.route.model : '已停止'}</td>
                <td>{decision.route ? (decision.price ?? '缺价') : '—'}</td>
                <td>{reason(decision.reason)}</td>
                <td>
                  <button
                    className={'btn small' + (focus === i ? ' primary' : '')}
                    aria-pressed={focus === i}
                    onClick={() => select(i)}
                  >
                    看{strategy[p.policy]}候选
                  </button>
                </td>
              </tr>
            )
          })}
        </Table>
      </Panel>
      <Panel title={strategy[plan.policy] + '策略 · 第 ' + (step + 1) + ' 次请求'} label="候选依据">
        <Table columns={['候选', '判定', '选择依据', '分配前余量', '窗口状态', '进度差']}>
          {selected.evidence.map((row) => (
            <tr key={row.id}>
              <td>
                #{row.id} · {row.model}
              </td>
              <td>{selected.route?.id === row.id ? '选中' : '未选中'}</td>
              <td>{reason(row.reason)}</td>
              <td>{row.remaining?.toLocaleString('zh-CN') ?? '未知'}</td>
              <td>{reason(row.quota)}</td>
              <td>
                {row.pressure === null ? '—' : (row.pressure > 0 ? '+' : '') + row.pressure + ' 个百分点'}
              </td>
            </tr>
          ))}
        </Table>
        <p className="panel-note">
          进度差为假设分配后已用额度的比例减去已过窗口的比例。正数表示消耗较快。额度过期或未知时不计算。
        </p>
      </Panel>
    </>
  )
}

function Experiment({
  app,
  action,
  apps,
  change,
}: {
  app: Client
  action: Action
  apps: Client[]
  change: (v: Client) => void
}) {
  const ctx = useDashboard()
  const [remaining, setRemaining] = useState('125')
  const [count, setCount] = useState('2')
  const [priced, setPriced] = useState(false)
  const [custom, setCustom] = useState<string>()
  const [result, setResult] = useState<Result>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const call = useRef<AbortController | undefined>(undefined)
  useEffect(() => () => call.current?.abort(), [])
  function clear() {
    call.current?.abort()
    setResult(undefined)
    setError('')
    setBusy(false)
  }
  const example = () => sample(app, Number(remaining), Math.min(128, Math.max(1, Number(count))), priced)
  async function compare() {
    clear()
    const controller = new AbortController()
    call.current = controller
    setBusy(true)
    try {
      if (custom !== undefined && custom.length > 131072) throw new Error('样本过大。请使用至多 128 个请求。')
      const source = batch(custom === undefined ? example() : JSON.parse(custom))
      const reply = await ctx.api.invoke(ctx.local.id, action, source.input, {
        localNode: ctx.local.id,
        signal: controller.signal,
      })
      if (reply.status !== 'ok') throw new Error('只读模拟不需要确认。已停止。')
      if (!controller.signal.aborted)
        setResult({ plans: report(reply.result, source), requests: source.requests })
    } catch (e) {
      if (!controller.signal.aborted)
        setError(
          e instanceof SyntaxError
            ? '无法解析样本 JSON。'
            : e instanceof Error
              ? e.message
              : '本机模拟失败。',
        )
    } finally {
      if (!controller.signal.aborted) setBusy(false)
    }
  }
  return (
    <>
      <Panel
        title="离线路由比较"
        label="离线路由比较"
        extra={
          <label className="report-select">
            目标应用
            <select value={app} onChange={(e) => change(e.target.value as Client)}>
              {apps.map((v) => (
                <option key={v} value={v}>
                  {appName(v)}
                </option>
              ))}
            </select>
          </label>
        }
      >
        <p className="panel-note">
          用同一批合成请求分别计算固定、有序和自适应策略。每次从初始额度开始，不连接模型、不改路由、不计入用量。
        </p>
        <form
          className="simulation"
          onSubmit={(event) => {
            event.preventDefault()
            void compare()
          }}
        >
          {custom === undefined ? (
            <>
              <p>
                固定策略指定候选 1。候选 2 健康且使用首选型号。候选 3
                偏好编程，使用允许的备选型号，每次请求消耗 125 个 Token。
              </p>
              <div className="simulation-fields">
                <label className="field">
                  <span>编程请求数</span>
                  <input
                    type="number"
                    min="1"
                    max="128"
                    required
                    value={count}
                    onChange={(e) => {
                      clear()
                      setCount(e.target.value)
                    }}
                  />
                </label>
                <label className="field">
                  <span>候选 3 的初始余量</span>
                  <input
                    type="number"
                    min="0"
                    max="1000000000000"
                    required
                    value={remaining}
                    onChange={(e) => {
                      clear()
                      setRemaining(e.target.value)
                    }}
                  />
                </label>
                <label className="check-field">
                  <input
                    type="checkbox"
                    checked={priced}
                    onChange={(e) => {
                      clear()
                      setPriced(e.target.checked)
                    }}
                  />
                  补齐候选 3 单价（输入 $2、输出 $3 / 百万）
                </label>
              </div>
            </>
          ) : (
            <label className="field">
              <span>合成样本 JSON</span>
              <textarea
                required
                rows={12}
                spellCheck={false}
                autoComplete="off"
                value={custom}
                onChange={(e) => {
                  clear()
                  setCustom(e.target.value)
                }}
              />
              <small>
                仅使用合成型号、数值和标签。最多 8 个候选、8 个额度池、128
                个请求。勿输入实际正文、账号、地址或密钥。
              </small>
            </label>
          )}
          {error && <Notice>{error}</Notice>}
          <div className="simulation-fields">
            <button className="btn primary" disabled={busy}>
              <Play size={15} />
              {busy ? '正在比较…' : '运行离线比较'}
            </button>
            <button
              className="btn"
              type="button"
              onClick={() => {
                clear()
                setCustom(custom === undefined ? JSON.stringify(example(), null, 2) : undefined)
              }}
            >
              {custom === undefined ? '编辑完整样本' : '返回示例并丢弃编辑'}
            </button>
          </div>
        </form>
      </Panel>
      {result && <Decisions {...result} />}
    </>
  )
}

export function Simulation() {
  const ctx = useDashboard()
  const apps = (['codex', 'agy'] as const).filter((a) => available(ctx, a))
  const [app, change] = useState<Client>(apps[0] ?? 'codex')
  const action = available(ctx, app)
  if (!action) return <Notice>该应用的本机模拟插件不可用。请核对插件和绑定。</Notice>
  return <Experiment key={app} app={app} apps={apps} change={change} action={action} />
}
