import { useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { CircleCheck, LoaderCircle } from 'lucide-react'
import { ApiError } from '../api'
import { day, stamp } from '../analysis/dates'
import { appName, type Action } from '../contracts'
import { useDashboard } from '../dashboard'
import { Modal, Notice, Table, number, translate } from '../ui'
import {
  cutoff,
  maintenanceAction,
  maintenanceInput,
  metrics,
  metricKeys,
  validImpact,
  type Impact,
  type Scope,
} from './maintenance'
import './maintenance.css'

const date = (at: number) => stamp(at, 0, true)
const reasons: Record<string, string> = {
  no_matches: '范围内没有可处理的记录。请核对节点、应用、渠道和 UTC 日期。',
  retention_window: '范围与保留期重叠。请提前截止日。',
  legacy_overlap: '旧账本存在交叠的历史记录，无法安全处理。请先核对来源和日汇总。',
  proxy_overlap: '范围内的代理与会话记录互相覆盖，无法确保处理后统计一致。',
  no_reduction: '压缩不会减少记录行数。请保留明细。',
  ambiguous_identity: '存在无法唯一核实的事件标识，请先核对来源。',
  too_many_rows: '选中记录超过 50,000 行，请缩小日期范围。',
  too_many_groups: '预计生成超过 5,000 组日汇总，请缩小日期范围。',
}

function Fields({ initial, busy }: { initial?: Scope; busy: boolean }) {
  const { nodes, actions } = useDashboard()
  const nodeList = useId()
  const appList = useId()
  const [retention, setRetention] = useState(initial?.retain_days ?? 30)
  const limit = cutoff(retention)
  return (
    <>
      <Notice>
        请先备份本机账本。压缩会以日汇总替代明细，清理会删除明细与日汇总。两项均不可撤销，合并备份不会恢复已清理的数据。
      </Notice>
      <fieldset disabled={busy} className="maintenance-fields">
        <label className="field">
          处理方式
          <select name="mode" defaultValue={initial?.mode ?? ''} required>
            <option value="">请选择</option>
            <option value="compact">压缩为日汇总</option>
            <option value="purge">清理所选记录</option>
          </select>
        </label>
        <label className="field">
          渠道
          <select name="channel" defaultValue={initial?.channel ?? ''} required>
            <option value="">请选择</option>
            <option value="sessions">本地会话与导入</option>
            <option value="gateway">网关实测</option>
          </select>
        </label>
        <label className="field">
          来源节点 ID
          <input
            name="node"
            required
            list={nodeList}
            defaultValue={initial?.node}
            placeholder="可填写历史节点 ID"
            maxLength={256}
          />
        </label>
        <datalist id={nodeList}>
          {nodes.map((n) => (
            <option key={n.id} value={n.id}>
              {n.name}
            </option>
          ))}
        </datalist>
        <label className="field">
          来源应用 ID
          <input
            name="app"
            required
            list={appList}
            defaultValue={initial?.app}
            placeholder="例如 codex"
            maxLength={256}
          />
        </label>
        <datalist id={appList}>
          {[...new Set(actions.map((a) => a.app).filter(Boolean))].map((app) => (
            <option key={app} value={app}>
              {appName(app)}
            </option>
          ))}
        </datalist>
        <label className="field">
          UTC 起始日
          <input
            name="from"
            type="date"
            min="1970-01-01"
            defaultValue={initial && date(initial.from)}
            required
          />
        </label>
        <label className="field">
          UTC 截止日（不含）
          <input name="to" type="date" min="1970-01-02" defaultValue={initial && date(initial.to)} required />
        </label>
        <label className="field">
          保留最近完整天数
          <input
            name="retain_days"
            type="number"
            min={1}
            max={36500}
            required
            defaultValue={initial?.retain_days ?? 30}
            onChange={(e) => setRetention(e.target.valueAsNumber)}
          />
        </label>
        <small>
          每次最多处理 366 天。
          {Number.isInteger(retention) && retention >= 1 && retention <= 36500 && (
            <>截止日最晚为 {date(limit)}。</>
          )}
        </small>
      </fieldset>
      <p className="helper">只维护本机账本，保留所有配额样本。保留期仅限本次，不会自动清理。</p>
    </>
  )
}

export function Summary({ impact: r, managed = false }: { impact: Impact; managed?: boolean }) {
  const { nodes } = useDashboard()
  const name = nodes.find((n) => n.id === r.node)?.name
  const value = (n: string | number) => (typeof n === 'string' ? n : number(n))
  return (
    <>
      {r.verified ? (
        <p role="status" className="result-heading success">
          <CircleCheck size={17} />
          操作已完成，账本回读校验通过。
        </p>
      ) : !r.safe ? (
        <Notice>
          {Object.hasOwn(reasons, r.reason) ? reasons[r.reason] : '预演未通过，请核对所选范围和本机账本。'}
        </Notice>
      ) : (
        <Notice>
          {r.mode === 'compact' ? '压缩后无法再查看原请求明细。' : '所选明细和日汇总将永久删除。'}
          后续补传不会恢复已处理的事件，新事件仍可入账。请核对备份与下表{managed ? '，再确认执行。' : '，再勾选末尾的确认框。'}
        </Notice>
      )}
      <dl className="result">
        <div>
          <dt>处理方式</dt>
          <dd>{r.mode === 'compact' ? '压缩为日汇总' : '清理所选记录'}</dd>
        </div>
        <div>
          <dt>来源节点</dt>
          <dd>
            {name && name + ' · '}
            {r.node}
          </dd>
        </div>
        <div>
          <dt>应用与渠道</dt>
          <dd>
            {appName(r.app)} · {translate(r.channel)}
          </dd>
        </div>
        <div>
          <dt>UTC 日期</dt>
          <dd>
            {date(r.from)} 至 {date(r.to)}（不含） · {(r.to - r.from) / day} 天
          </dd>
        </div>
        <div>
          <dt>保护范围</dt>
          <dd>最近 {number(r.retain_days)} 个完整日和当天</dd>
        </div>
        <div>
          <dt>范围内记录</dt>
          <dd>
            明细 {number(r.details)} 行 · 日汇总 {number(r.days)} 行
          </dd>
        </div>
        <div>
          <dt>配额样本</dt>
          <dd>保留 {number(r.observations)} 条</dd>
        </div>
        {r.mode === 'compact' && (
          <div>
            <dt>新增日汇总</dt>
            <dd>{number(r.rollups)} 行</dd>
          </div>
        )}
      </dl>
      {r.safe && (
        <Table columns={['范围内统计', '处理前', r.verified ? '处理后' : '预计处理后']}>
          {metricKeys.map((key) => (
            <tr key={key}>
              <td>{metrics[key]}</td>
              <td className="wrap">{value(r.before[key])}</td>
              <td className="wrap">{value(r.after[key])}</td>
            </tr>
          ))}
        </Table>
      )}
      <details className="mono">
        <summary>核对账本快照与回执</summary>
        <p>原快照 · {r.ledger_snapshot}</p>
        <p>回执 · {r.receipt}</p>
      </details>
    </>
  )
}

type Review = { impact: Impact; operation: string; expires: number }

export function MaintenanceDialog({ action, onClose }: { action: Action; onClose: () => void }) {
  const { local, snapshot, actions, api } = useDashboard()
  const client = useQueryClient()
  const current = maintenanceAction(actions)
  const [target] = useState(local.id)
  const sameLedger =
    local.id === target &&
    snapshot.node.id === target &&
    local.online &&
    snapshot.node.online &&
    current?.plugin === action.plugin
  // A plugin can be temporarily disabled and later return under the same
  // name. Never re-enable an existing confirmation after a route change.
  const [changed, setChanged] = useState(false)
  useEffect(() => {
    if (!sameLedger) setChanged(true)
  }, [sameLedger])
  const available = sameLedger && !changed
  const [scope, setScope] = useState<Scope>()
  const [review, setReview] = useState<Review>()
  const [expired, setExpired] = useState(false)
  const [accepted, setAccepted] = useState(false)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const lock = useRef(false)
  const done = review?.impact.verified
  const closed = done || !available || Boolean(review && error)
  const canConfirm = !closed && review?.impact.safe && !expired && accepted

  useEffect(() => {
    if (!review || !review.impact.safe || review.impact.verified) return
    const timer = window.setTimeout(() => setExpired(true), review.expires - Date.now())
    return () => window.clearTimeout(timer)
  }, [review])

  function edit() {
    setReview(undefined)
    setAccepted(false)
    setExpired(false)
    setError('')
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (lock.current || closed || (review && !canConfirm)) return
    if (review && Date.now() >= review.expires) {
      setExpired(true)
      return
    }
    lock.current = true
    setBusy(true)
    setError('')
    try {
      if (!review) {
        const input = maintenanceInput(new FormData(event.currentTarget))
        const reply = await api.invoke(target, action, input)
        if (
          reply.status !== 'preview' ||
          typeof reply.operation_id !== 'string' ||
          !reply.operation_id.trim() ||
          !validImpact(reply.result, input)
        )
          throw Error('预演与所选范围不符或校验信息不全，已停止。')
        setScope(input)
        setReview({ impact: reply.result, operation: reply.operation_id, expires: Date.now() + 120_000 })
      } else {
        const reply = await api.confirm(target, review.operation)
        if (!scope || reply.status !== 'ok' || !validImpact(reply.result, scope, review.impact))
          throw Error('未收到与预演一致的校验回执。')
        setReview({ ...review, impact: reply.result })
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : '账本维护失败。'
      const cancelled = err instanceof ApiError && ['expired', 'conflict', 'forbidden'].includes(err.code)
      setError(review && !cancelled ? message + ' 请核对账本和操作记录，系统不会自动重试。' : message)
    } finally {
      if (review) void client.invalidateQueries()
      lock.current = false
      setBusy(false)
    }
  }

  return (
    <Modal
      title="压缩或清理账本"
      detail={'本机 · ' + local.name + ' · ' + target}
      onClose={onClose}
      busy={busy}
      className="maintenance"
    >
      <form method="post" autoComplete="off" onSubmit={submit}>
        <div className="modal-body" key={!review ? 'form' : closed ? 'done' : 'review'}>
          {!available ? (
            <Notice>本机账本或绑定已变化，请关闭窗口后重新预览。</Notice>
          ) : review && error ? (
            <Notice>{error}</Notice>
          ) : (
            <>
              {error && <Notice>{error}</Notice>}
              {review ? <Summary impact={review.impact} /> : <Fields busy={busy} initial={scope} />}
              {!closed && !busy && expired && <Notice>预演已过期，请重新核对范围。</Notice>}
              {review?.impact.safe && !closed && !expired && (
                <label className="check-field">
                  <input
                    type="checkbox"
                    checked={accepted}
                    disabled={busy}
                    onChange={(e) => setAccepted(e.target.checked)}
                  />
                  我已核对范围，了解此操作不可撤销
                </label>
              )}
            </>
          )}
        </div>
        <footer>
          <button type="button" className="btn" onClick={onClose} disabled={busy}>
            {closed ? '关闭窗口' : '取消'}
          </button>
          {!closed && review && (
            <button type="button" className="btn" onClick={edit} disabled={busy}>
              修改范围
            </button>
          )}
          {!closed && (!review || (review.impact.safe && !expired)) && (
            <button
              type="submit"
              key={review ? 'confirm' : 'preview'}
              className={review ? 'btn danger' : 'btn primary'}
              disabled={busy || (!!review && !canConfirm)}
            >
              {busy && <LoaderCircle className="spin" size={15} />}
              {!review ? '预览影响' : scope?.mode === 'purge' ? '确认清理' : '确认压缩'}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
