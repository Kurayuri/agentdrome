import { useState, type FormEvent } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Pause, Play, RefreshCw, Settings2 } from 'lucide-react'
import { ApiError } from '../api'
import { JobTable, type Jobs } from '../JobHistory'
import type { Schedule, Settings } from '../local'
import { Empty, Notice, Panel, Pending, number, time } from '../ui'
import { useControl } from './control'
import '../local.css'

type Policy = Settings & { requires_quota: boolean }
interface Status {
  settings: Policy
  jobs: Jobs
}

export function scheduleText(schedule: Schedule) {
  const tasks = [schedule.usage && '本机用量', schedule.quota && '联网配额'].filter(Boolean)
  return tasks.length ? tasks.join('和') + ' · 每 ' + number(schedule.seconds) + ' 秒' : '仅手动同步'
}

function useStatus(poll: boolean) {
  const { node, local, query, epoch, allowed } = useControl()
  return useQuery({
    queryKey: ['management', local.id, node.id, 'collection.status', epoch],
    enabled: allowed('collection.status'),
    staleTime: 0,
    gcTime: 0,
    networkMode: 'always',
    queryFn: async ({ signal }) => {
      const data = await query<Status>('collection.status', {}, signal)
      if (!data?.settings?.saved || !data.settings.effective || !Array.isArray(data.settings.overrides) ||
          !Number.isSafeInteger(data.settings.revision) ||
          !Array.isArray(data.jobs?.latest) || !Array.isArray(data.jobs.history)) {
        throw new Error('目标节点返回的采集设置不完整，请核对版本。')
      }
      return data
    },
    refetchInterval: ({ state }) => {
      if (!poll || state.error) return false
      const policy = state.data?.settings.effective
      if (state.data?.jobs.latest.some(row => row.status === 'running')) return 2_000
      return policy?.usage || policy?.quota ? 5_000 : false
    },
  })
}

function Summary({ policy, observed }: { policy: Policy; observed: number }) {
  return (
    <div className="local-effective stack" aria-label="目标采集状态">
      <strong>当前生效 · {policy.paused ? '已暂停' : scheduleText(policy.effective)}</strong>
      <small>已保存 · {scheduleText(policy.saved)} · 修订 {policy.revision} · 读取于 {time(observed / 1000)}</small>
      {policy.paused && <small>已保留采集计划。恢复时沿用上次执行时间和失败后的等待期限。</small>}
      {policy.overrides.length > 0 && (
        <small>服务环境变量优先于已保存的计划 · {policy.overrides.join('、')}</small>
      )}
    </div>
  )
}

// The operation journal has no request body or receipt payload. Read current
// state separately, with its own authorization, even for a successful action.
export function CollectionReadback() {
  const status = useStatus(false)
  if (status.error) return <Notice>无法核对采集计划。{status.error.message}</Notice>
  if (!status.data) return <Pending />
  return <Summary policy={status.data.settings} observed={status.dataUpdatedAt} />
}

interface Draft {
  revision: number
  usage: boolean
  quota: boolean
  seconds: string
}

function Editor({ policy, observed, stale, done }: {
  policy: Policy
  observed: number
  stale: boolean
  done: (revision: number) => void
}) {
  const { allowed, preview } = useControl()
  const [draft, setDraft] = useState<Draft>()
  const [busy, setBusy] = useState(false)
  const { saved, revision, paused } = policy
  const value = draft ?? { ...saved, revision, seconds: String(saved.seconds) }
  const seconds = Number(value.seconds)
  const changed = seconds !== saved.seconds || value.usage !== saved.usage || value.quota !== saved.quota
  const conflict = value.revision !== revision
  const canWrite = allowed('collection.schedule')
  const canQuota = canWrite && allowed('collection.quota')
  const privileged = saved.quota || value.quota || policy.requires_quota
  const canEdit = canWrite && (!privileged || canQuota)
  const toggle = !paused ? 'collection.pause'
    : policy.requires_quota ? 'collection.resume_quota' : 'collection.resume'
  const valid = Number.isInteger(seconds) && seconds >= 10 && seconds <= 86_400
  const blocked = stale || busy || conflict

  async function review(action: string, schedule?: Schedule) {
    if (blocked || !allowed(action)) return
    setBusy(true)
    try {
      await preview(action, schedule ? { revision, schedule } : { revision }, result => {
        setDraft(undefined)
        if (typeof result.revision === 'number') done(result.revision)
      })
    } finally {
      setBusy(false)
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!changed || !canEdit || !valid) return
    void review(privileged ? 'collection.quota' : 'collection.schedule',
      { usage: value.usage, quota: value.quota, seconds })
  }

  return (
    <form className="local-form" onSubmit={submit}>
      <Summary policy={policy} observed={observed} />
      {conflict && (
        <Notice>
          采集计划已在其他页面更改。请核对新设置后重新编辑。{' '}
          <button type="button" className="link" onClick={() => setDraft(undefined)}>载入最新设置</button>
        </Notice>
      )}
      <fieldset className="local-fields" disabled={blocked || !canEdit}>
        <legend>保存到目标节点的计划</legend>
        <label className="check-field">
          <input type="checkbox" aria-label="读取会话用量" checked={value.usage}
            onChange={event => setDraft({ ...value, usage: event.target.checked })} />
          <span className="stack">
            读取会话用量
            <small>采集目标节点默认目录和受管目录中的计量信息。会话正文和路径留在原节点。</small>
          </span>
        </label>
        <label className="check-field">
          <input type="checkbox" aria-label="联网查询配额" checked={value.quota} disabled={!canQuota}
            onChange={event => setDraft({ ...value, quota: event.target.checked })} />
          <span className="stack">
            联网查询配额
            <small>{canQuota ? '目标节点使用当前原生登录查询配额。调整联网计划需要再次验证身份。'
              : '需要目标节点同时授予采集设置和联网配额权限。'}</small>
          </span>
        </label>
        <div className="local-row">
          <label className="field">
            <span>采集间隔（秒）</span>
            <input type="number" min={10} max={86400} required value={value.seconds}
              onChange={event => setDraft({ ...value, seconds: event.target.value })} />
          </label>
          <small>10 至 86,400 秒。两项都关闭时仅保留手动同步。</small>
        </div>
      </fieldset>
      {!canEdit && <small>{canWrite ? '此计划涉及联网配额，暂时无法编辑。' : '当前只能查看采集计划。'}</small>}
      <div className="flex flex-wrap items-center justify-end gap-2">
        {changed && !conflict && (
          <button type="button" className="link mr-auto" onClick={() => setDraft(undefined)}>放弃修改</button>
        )}
        {(paused || policy.effective.usage || policy.effective.quota) && (
          <button type="button" className="btn" disabled={blocked || !allowed(toggle) || changed}
            onClick={() => void review(toggle)}>
            {paused ? <Play size={15} /> : <Pause size={15} />}
            {paused ? '恢复采集' : '暂停采集'}
          </button>
        )}
        <button type="submit" className="btn primary" disabled={blocked || !canEdit || !changed || !valid}>
          <Settings2 size={16} />预览采集计划
        </button>
      </div>
    </form>
  )
}

function CollectionPanel() {
  const { node, allowed } = useControl()
  const [confirmed, setConfirmed] = useState<number>()
  const status = useStatus(true)
  if (!allowed('collection.status')) return <Empty title="目标节点未授权查看采集计划" />
  // On loss of authority, clear the view. Only a transport failure permits
  // showing a timestamped prior reading while the controls are disabled.
  const offline = status.error instanceof ApiError && ['network', 'offline'].includes(status.error.code)
  const data = !status.error || offline ? status.data : undefined
  return (
    <div className="grid min-w-0 gap-4">
      <Panel title={node.name + ' · 采集计划'} label="目标采集计划"
        extra={
          <button className="btn small" disabled={status.isFetching} onClick={() => void status.refetch()}>
            <RefreshCw className={status.isFetching ? 'spin' : ''} />刷新计划
          </button>
        }>
        {status.error && <Notice>{status.error.message}{data && ' 仅显示上次读取的状态。'}</Notice>}
        {status.isPending && <Pending />}
        {data && <>
          <Editor policy={data.settings} stale={!!status.error} observed={status.dataUpdatedAt} done={setConfirmed} />
          {!status.error && confirmed === data.settings.revision && (
            <p className="panel-note" role="status">已从目标节点核对采集计划 · 修订 {confirmed}</p>
          )}
        </>}
      </Panel>
      {data && (
        <Panel title="采集执行记录" label="采集执行记录">
          <div className="local-form">
            <JobTable jobs={data.jobs} />
          </div>
        </Panel>
      )}
    </div>
  )
}

export function Collection() {
  const { node } = useControl()
  return <CollectionPanel key={node.id} />
}
