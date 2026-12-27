import { useState } from 'react'
import { ChevronRight, History } from 'lucide-react'
import type { Host } from './contracts'
import { useDashboard } from './dashboard'
import { useIdentity } from './identity/Identity'
import { Modal, Notice, time } from './ui'

const actions = { switch: '版本切换', rollback: '版本回退' }
const stages = {
  stopping: '停止服务',
  stopped: '服务已停',
  starting: '启动服务',
  healthy: '健康检查通过',
  restoring: '等待恢复备份',
}
const outcomes = {
  running: { label: '未完成', tone: 'wait' },
  applied: { label: '已应用', tone: 'good' },
  failed: { label: '失败', tone: 'bad' },
  rolled_back: { label: '已回退', tone: 'good' },
}

interface Rollout {
  id: string
  node_id: string
  batch: string
  action: keyof typeof actions
  from_version: string | null
  to_version: string | null
  release_sha256: string
  status: keyof typeof outcomes
  stage: keyof typeof stages
  started_at: number
  finished_at: number | null
}

export interface Service {
  mode: 'serving' | 'one_shot'
  uptime_seconds: number
  history_status: 'ok' | 'unavailable'
  rollouts: Rollout[]
}

function duration(seconds: number) {
  const days = Math.floor(seconds / 86400)
  const hours = Math.floor((seconds % 86400) / 3600)
  const minutes = Math.floor((seconds % 3600) / 60)
  if (days) return days + ' 天 ' + hours + ' 小时'
  if (hours) return hours + ' 小时 ' + minutes + ' 分'
  if (minutes) return minutes + ' 分 ' + (seconds % 60) + ' 秒'
  return seconds + ' 秒'
}

// Service health and history can fail independently. Never show another
// device's entries, or report an unreadable history as an empty one.
function validEntry(entry: Rollout, node: string) {
  return (
    entry?.node_id === node &&
    typeof entry.id === 'string' &&
    !!entry.id &&
    typeof entry.batch === 'string' &&
    !!entry.batch &&
    Object.hasOwn(actions, entry.action) &&
    Object.hasOwn(stages, entry.stage) &&
    Object.hasOwn(outcomes, entry.status) &&
    [entry.from_version, entry.to_version].every((v) => v === null || typeof v === 'string') &&
    typeof entry.release_sha256 === 'string' &&
    /^[a-f0-9]{64}$/i.test(entry.release_sha256) &&
    Number.isSafeInteger(entry.started_at) &&
    entry.started_at >= 0 &&
    (entry.status === 'running'
      ? entry.finished_at === null
      : entry.finished_at !== null &&
        Number.isSafeInteger(entry.finished_at) &&
        entry.finished_at >= entry.started_at)
  )
}

export function serviceFor(node: string, service?: Service | null) {
  if (
    !service ||
    !['serving', 'one_shot'].includes(service.mode) ||
    !Number.isSafeInteger(service.uptime_seconds) ||
    service.uptime_seconds < 0
  )
    return
  const history =
    service.history_status === 'ok' &&
    Array.isArray(service.rollouts) &&
    service.rollouts.length <= 16 &&
    service.rollouts.every((entry) => validEntry(entry, node)) &&
    new Set(service.rollouts.map((entry) => entry.id)).size === service.rollouts.length
      ? service.rollouts
      : null
  return {
    mode: service.mode,
    label: service.mode === 'serving' ? '常驻服务' : '单次命令',
    duration: duration(service.uptime_seconds),
    history,
  }
}

type Health = NonNullable<ReturnType<typeof serviceFor>>

export function ServiceHealth({ service, live }: { service?: Health; live: boolean }) {
  if (!service) return <small>服务信息未报告</small>
  return (
    <small className="fleet-health">
      {!live && '上次为'}
      {service.label} · {service.duration}
    </small>
  )
}

function RolloutDetails({ entry, live }: { entry: Rollout; live: boolean }) {
  const result = outcomes[entry.status]
  return (
    <li>
      <details>
        <summary>
          <ChevronRight size={16} aria-hidden="true" />
          <span className="stack">
            <strong>批次 {entry.batch}</strong>
            <span>
              {actions[entry.action]} · {entry.from_version || '未知版本'} → {entry.to_version || '未知版本'}
            </span>
            <small>
              {time(entry.started_at)} · {stages[entry.stage]}
            </small>
          </span>
          <span className={'badge ' + (live ? result.tone : 'mute')}>{result.label}</span>
        </summary>
        <dl className="fleet-log-fields">
          <div>
            <dt>执行 ID</dt>
            <dd className="mono">{entry.id}</dd>
          </div>
          <div>
            <dt>开始时间</dt>
            <dd>{new Date(entry.started_at * 1000).toLocaleString('zh-CN')}</dd>
          </div>
          <div>
            <dt>结束时间</dt>
            <dd>
              {entry.finished_at === null ? '未记录' : new Date(entry.finished_at * 1000).toLocaleString('zh-CN')}
            </dd>
          </div>
          <div>
            <dt>清单 SHA-256</dt>
            <dd className="mono">{entry.release_sha256}</dd>
          </div>
        </dl>
      </details>
    </li>
  )
}

function LocalSteps() {
  return (
    <details className="fleet-steps">
      <summary>在设备本机维护</summary>
      <p>仅在目标设备本机终端操作。先核对节点 ID、状态目录和服务用户。一次更新一批，核实本批服务后再继续。</p>
      <ol>
        <li>
          用 <code>agentdrome rollout status</code> 查看本机记录。Linux 受管用户服务可用 <code>rollout switch</code>{' '}
          预演，核对批次、目标版本和可信清单摘要后确认停机。
        </li>
        <li>
          停机后用 <code>recovery backup</code> 备份，分开保管密钥文件，再用 <code>recovery verify</code>{' '}
          校验。确认 <code>rollout resume</code> 后核对版本及健康状态。
        </li>
        <li>
          回退先用 <code>rollout rollback</code> 预演并确认停机，封存新版数据目录。用封存目录作为{' '}
          <code>--home</code>，通过 <code>recovery restore</code> 将升级前备份恢复到已腾空的原路径。
          切回原路径，核对 <code>rollout resume</code> 预演后启动旧版。避免两个版本共用目录写入。
        </li>
      </ol>
    </details>
  )
}

export function ServiceHistory({
  host,
  service,
  live,
  at,
}: {
  host: Host
  service: Health
  live: boolean
  at: number
}) {
  const [open, setOpen] = useState(false)
  const { admin } = useIdentity()
  const { openManagement, snapshot } = useDashboard()
  const history = service.history
  const latest = history?.[0]
  return (
    <>
      <button className="link fleet-history" onClick={() => setOpen(true)}>
        <History size={14} aria-hidden="true" />
        升级记录{history && ' ' + history.length}
      </button>
      {!history && <small>升级记录不可用</small>}
      {latest && (
        <small className={live && latest.status === 'failed' ? 'danger' : undefined}>
          最近{actions[latest.action]} · {outcomes[latest.status].label}
        </small>
      )}
      {open && (
        <Modal
          title={host.name + ' · 升级记录'}
          detail={(live ? '实时观测' : '仅历史记录') + ' · ' + time(at)}
          onClose={() => setOpen(false)}
        >
          <div className="modal-body">
            <div className="stack">
              <strong>{service.label} · 观测时已运行 {service.duration}</strong>
              <small className="mono">{host.id}</small>
            </div>
            {!live && <Notice>仅显示上次观测，无法确认当前服务或后续操作结果。</Notice>}
            {service.mode === 'one_shot' && <small>时长属于本次命令进程，常驻服务状态未知。</small>}
            {!history ? (
              <Notice>无法读取此设备的升级记录。请在设备本机核对记录文件和权限。</Notice>
            ) : !history.length ? (
              <p className="muted">暂无升级记录</p>
            ) : (
              <>
                <small>按记录写入顺序从新到旧，最多显示 16 条。展开可核对执行 ID、时间和清单摘要。</small>
                <ol className="fleet-log" aria-label="分批升级与回退记录">
                  {history.map((entry) => (
                    <RolloutDetails key={entry.id} entry={entry} live={live} />
                  ))}
                </ol>
              </>
            )}
            {admin ? (
              <div className="stack">
                <small>此处显示旧版维护历史。请在管理中心的“升级与恢复”查看签名版本、实时批次及备份。跨节点升级从中心本机发起。</small>
                {openManagement && host.id === snapshot.node.id && (
                  <button className="btn" type="button" onClick={() => {
                    setOpen(false)
                    openManagement('updates')
                  }}>打开升级与恢复</button>
                )}
              </div>
            ) : <LocalSteps />}
          </div>
          <footer>
            <button className="btn" onClick={() => setOpen(false)}>
              关闭窗口
            </button>
          </footer>
        </Modal>
      )}
    </>
  )
}
