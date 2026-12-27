import { useState } from 'react'
import { Fingerprint } from 'lucide-react'
import { useIdentity } from '../../identity/Identity'
import { Notice, Pending } from '../../ui'
import { useControl } from '../control'
import { useInstanceList } from '../instances/useInstanceList'
import { useAccess } from '../useAccess'
import { app, Backup, Branch, CopyNumber, useMetadata, type Thread } from './Backup'

interface Mapping {
  backup_id: string
  restore_id: string
  workspace: string
  copy: number
  restored: boolean
}
type History = { backups: string[]; mappings: Mapping[] }
type Verified = { backup_id: string; verified: boolean; sessions: Thread[] }

function Resume({ target, threads }: { target: Mapping; threads: Thread[] }) {
  const { allowed, preview } = useControl()
  const { allowed: permits } = useAccess(app)
  const [thread, setThread] = useState('')
  const [instance, setInstance] = useState('')
  const [started, setStarted] = useState(false)
  const canStart = allowed('sessions.resume') && allowed('instances.list') && allowed('instances.start')
  const table = useInstanceList(canStart)
  const available = table.data?.instances.filter(item => item.workspace === target.workspace
    && permits('sessions.resume', item.id) && permits('instances.start', item.id)
    && item.mode === 'interactive' && !item.run?.running) ?? []
  const current = available.find(item => item.id === instance)
  return (
    <section className="panel grid gap-3 p-4" aria-label="显式续跑">
      <h2>4 · 从恢复副本启动临时分支</h2>
      <p className="helper">只加载选中的未归档分支。不会发送历史消息。停止实例后可再次从原恢复副本派生分支。</p>
      {started && <div className="management-ok">临时分支已启动，尚未发送消息。可在受管实例中连接或停止。</div>}
      {!canStart ? <Notice>需要单独委托续跑、查看和控制受管实例。</Notice>
        : table.error ? <Notice>无法核对实例，请重新检查目标状态。</Notice>
        : !table.data ? <Pending /> : !available.length ?
          <small>工作区「{target.workspace}」需要已停止的交互式实例。请核实账号，并向同一实例委托查看、控制和续跑权限。</small> : (
          <>
            <label className="field">待续跑分支
              <select value={thread} onChange={event => setThread(event.target.value)}>
                <option value="">请选择分支</option>
                {threads.filter(item => !item.archived).map(item => (
                  <option value={item.session_id} key={item.session_id}>
                    {item.session_id} · {item.parent_id ? '子分支' : '根会话'}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">受管交互实例
              <select value={current?.id ?? ''} onChange={event => setInstance(event.target.value)}>
                <option value="">请选择已停止的实例</option>
                {available.map(item => <option value={item.id} key={item.id}>{item.name}</option>)}
              </select>
            </label>
            <div><button className="btn primary" disabled={!thread || !current} onClick={() => {
              if (!current) return
              void preview('sessions.resume', {
                app, instance: current.id, account_id: current.account_id, session_id: thread, restore_id: target.restore_id,
              }, receipt => setStarted(receipt.started === true && receipt.turn_sent === false))
            }}>启动所选分支</button></div>
          </>
        )}
    </section>
  )
}

function Restore({ backup, mappings, chosen, choose }: {
  backup: string
  mappings: Mapping[]
  chosen: string
  choose(id: string): void
}) {
  const { preview, allowed } = useAccess(app)
  const [workspace, setWorkspace] = useState('')
  const [copy, setCopy] = useState(0)
  const report = useMetadata<Verified>('sessions.verify', { backup_id: backup })
  const options = useMetadata<{ workspaces: string[] }>('sessions.workspaces', {})
  const workspaces = options?.data?.workspaces ?? []
  const name = workspaces.includes(workspace) ? workspace : workspaces[0]
  const selected = mappings.find(item => item.restore_id === chosen) ?? mappings.at(-1)
  const image = report?.data
  if (report?.failed || image && (!image.verified || image.backup_id !== backup))
    return <Notice>备份完整性无法核实。请重新核对，或使用另一副本编号备份。不会覆盖已有数据。</Notice>
  if (!image) return <Pending />
  return (
    <>
      <section className="panel grid gap-3 p-4" aria-label="目标映射">
        <h2>2 · 选择目标工作区</h2>
        <strong>备份已核实 · {image.sessions.length} 个分支节点</strong>
        {image.sessions.map(item => <Branch key={item.session_id} item={item} />)}
        <p className="helper">将以上项目统一映射到所选工作区和原生 OpenAI 提供方。只变更恢复副本中的相关元数据，保留分支结构。</p>
        {!allowed('sessions.map') ? <Notice>当前目标未委托映射权限。</Notice>
          : options?.failed ? <Notice>无法核对目标工作区。</Notice>
          : !options?.data ? <Pending /> : !name ?
            <small>尚无可用工作区，请先创建目标受管实例。</small> : (
            <div className="flex flex-wrap gap-3 items-end">
              <label className="field">目标工作区
                <select value={name} onChange={event => setWorkspace(event.target.value)}>
                  {workspaces.map(item => <option key={item} value={item}>{item}</option>)}
                </select>
              </label>
              <CopyNumber label="恢复副本编号" value={copy} change={setCopy} />
              <button className="btn" onClick={() => void preview('sessions.map',
                { app, backup_id: backup, workspace: name, copy }, receipt => {
                  if (typeof receipt.restore_id === 'string') choose(receipt.restore_id)
                })}>核准目标映射</button>
            </div>
          )}
      </section>
      {selected && (
        <section className="panel grid gap-3 p-4" aria-label="隔离恢复">
          <h2>3 · 恢复到隔离目录</h2>
          <label className="field">已批准的映射
            <select value={selected.restore_id} onChange={event => choose(event.target.value)}>
              {mappings.map(item => (
                <option key={item.restore_id} value={item.restore_id}>
                  {item.workspace} · 副本 {item.copy} · {item.restore_id.slice(0, 12)}
                </option>
              ))}
            </select>
          </label>
          <p className="helper">遇到副本冲突时，请选择新的恢复副本编号，并重新核准映射。</p>
          <div className="flex gap-3 flex-wrap items-center">
            <button className="btn primary" disabled={!allowed('sessions.restore')}
              onClick={() => void preview('sessions.restore', { app, restore_id: selected.restore_id })}>
              {selected.restored ? '重新核实恢复副本' : '恢复隔离副本'}
            </button>
            {selected.restored && <strong>已恢复 · 未自动启动</strong>}
          </div>
        </section>
      )}
      {selected?.restored && <Resume key={selected.restore_id} target={selected} threads={image.sessions} />}
    </>
  )
}

function Workflow() {
  const [view, setView] = useState(false)
  const [backup, setBackup] = useState('')
  const [restore, setRestore] = useState('')
  const history = useMetadata<History>('sessions.history', {}, view)
  const records = history?.data
  return (
    <>
      <Backup saved={id => { setBackup(id); setRestore(''); setView(true) }} />
      <section className="panel grid gap-3 p-4" aria-label="迁移记录">
        <div className="flex items-center justify-between flex-wrap gap-2">
          <h2>个人迁移记录</h2>
          <button className="btn small" onClick={() => setView(!view)}>{view ? '收起记录' : '读取备份记录'}</button>
        </div>
        {view && (history?.failed ? <Notice>无法核实目标上的迁移记录。</Notice> : !records ? <Pending /> :
          !records.backups.length ? <small>暂无备份记录。</small> : (
            <label className="field">会话备份
              <select value={backup} onChange={event => { setBackup(event.target.value); setRestore('') }}>
                <option value="">请选择要核实的备份</option>
                {records.backups.map(id => <option key={id} value={id}>{id.slice(0, 24)}</option>)}
              </select>
            </label>
          ))}
      </section>
      {view && records?.backups.includes(backup) && (
        <Restore key={backup} backup={backup} mappings={records.mappings.filter(item => item.backup_id === backup)}
          chosen={restore} choose={setRestore} />
      )}
    </>
  )
}

export function Migration() {
  const { allowed } = useAccess(app)
  const identity = useIdentity()
  const [error, setError] = useState(false)
  if (!allowed('sessions.backup')) return <Notice>此节点未委托原生会话备份。限时阅读不能授权迁移或启动。</Notice>
  if (!identity.verified) return (
    <div className="grid gap-3 justify-items-start">
      <small>迁移操作需要再次验证身份。此验证不会开启会话正文阅读。</small>
      <button className="btn" disabled={identity.busy} onClick={() => {
        setError(false)
        void identity.reauthenticate().catch(() => setError(true))
      }}><Fingerprint size={16} />再次验证身份</button>
      {error && <Notice>验证未完成，请重试。</Notice>}
    </div>
  )
  return <Workflow />
}
