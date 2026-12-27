import { useEffect, useRef, useState } from 'react'
import type { Fields } from '../../contracts'
import { Notice, Pending, time } from '../../ui'
import { useAccess } from '../useAccess'

export type Thread = {
  session_id: string
  parent_id: string | null
  provider: string
  project_ref: string
  updated_at: number
  archived: boolean
}
type Index = { items: Thread[]; next_offset: number | null }
export const app = 'codex'

// Only projected metadata reaches this view. Do not put even these results in
// the dashboard query cache or automatically retry after a disconnection.
export function useMetadata<T>(action: string, params: Fields, enabled = true) {
  const { query, node, epoch, allowed } = useAccess(app)
  const [result, setResult] = useState<{ key: string; data?: T; failed?: boolean }>()
  const input = JSON.stringify({ ...params, app })
  const key = JSON.stringify([node.id, action, input])
  const active = enabled && allowed(action)
  useEffect(() => {
    if (!active) return
    const controller = new AbortController()
    const { signal } = controller
    void query<T>(action, JSON.parse(input), signal).then(data => {
      if (!signal.aborted) setResult({ key, data })
    }).catch(() => {
      if (!signal.aborted) setResult({ key, failed: true })
    })
    return () => controller.abort()
  }, [active, key, input, action, query, epoch])
  return active && result?.key === key ? result : undefined
}

export function CopyNumber({ label, value, change }: { label: string; value: number; change: (n: number) => void }) {
  return <label className="field">{label}
    <input type="number" min="0" max="65535" className="max-w-32" value={value}
      onChange={e => change(Math.min(65535, Math.max(0, Math.trunc(Number(e.target.value)))))} />
  </label>
}

export function Branch({ item }: { item: Thread }) {
  return <div className="stack">
    <strong className="mono">{item.session_id}</strong>
    <small>{item.parent_id ? '父会话 ' + item.parent_id : '根会话'}{item.archived && ' · 已归档'}</small>
    <small>来源项目 {item.project_ref} · {item.provider === 'openai' ? 'OpenAI' : '其他提供方'} · {time(item.updated_at)}</small>
  </div>
}

function Loaded() {
  const { query, allowed } = useAccess(app)
  const [id, setId] = useState('')
  const [status, setStatus] = useState('')
  const [busy, setBusy] = useState(false)
  const pending = useRef<AbortController | undefined>(undefined)
  useEffect(() => () => pending.current?.abort(), [])
  const valid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id)

  async function check() {
    if (pending.current || !valid) return
    const controller = new AbortController()
    pending.current = controller
    setBusy(true)
    setStatus('')
    try {
      const result = await query<Fields>('sessions.loaded', { app, session_id: id }, controller.signal)
      if (controller.signal.aborted || result.session_id !== id) return
      setStatus(result.status === 'offline' ? '原生客户端控制接口离线，无法判定加载状态。'
        : result.status !== 'ok' ? '未能在分页上限内判定加载状态。'
        : result.loaded ? '该会话已加载。' : '已加载列表中没有该会话。')
    } catch {
      if (!controller.signal.aborted) setStatus('无法核实目标客户端的加载状态。')
    } finally {
      pending.current = undefined
      if (!controller.signal.aborted) setBusy(false)
    }
  }

  return <details>
    <summary>检查原生会话加载状态</summary>
    <p className="helper">只查询目标上已运行的客户端，不会启动或恢复会话。此结果不能代替停机检查。</p>
    <div className="flex flex-wrap items-end gap-2">
      <label className="field">原生会话 ID
        <input value={id} maxLength={36} disabled={busy} autoComplete="off" placeholder="会话 UUID"
          onChange={event => { setId(event.target.value.trim().toLowerCase()); setStatus('') }} />
      </label>
      <button className="btn small" disabled={busy || !valid || !allowed('sessions.loaded')}
        onClick={() => void check()}>{busy ? '正在核实…' : '核实加载状态'}</button>
    </div>
    {status && <small role="status">{status}</small>}
  </details>
}

export function Backup({ saved }: { saved(id: string): void }) {
  const { preview, allowed } = useAccess(app)
  const [offset, setOffset] = useState<number>()
  const [checked, setChecked] = useState<string[]>([])
  const [children, setChildren] = useState(true)
  const [copy, setCopy] = useState(0)
  const index = useMetadata<Index>('sessions.index', { offset }, offset !== undefined)
  const rows = index?.data
  return (
    <section className="panel grid gap-3 p-4" aria-label="原生备份">
      <h2>1 · 从停机索引选择会话</h2>
      <p className="helper">目标的默认 Codex 索引须处于离线状态。原生日志可能含有工具输出和隐藏上下文，完整副本只保存在目标节点。</p>
      <Loaded />
      <div className="flex flex-wrap gap-2 items-center">
        {offset === undefined ?
          <button className="btn" disabled={!allowed('sessions.index')} onClick={() => setOffset(0)}>读取停机索引</button> : (
            <>
              <button className="btn small" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - 20))}>上一页</button>
              <button className="btn small" disabled={!rows?.next_offset} onClick={() => {
                if (rows?.next_offset) setOffset(rows.next_offset)
              }}>下一页</button>
              <button className="link" onClick={() => { setOffset(undefined); setChecked([]) }}>收起索引</button>
            </>
          )}
      </div>
      {index?.failed && <Notice>索引不可用。请核实目标是否在线、默认客户端是否已关闭，再重新读取。</Notice>}
      {offset !== undefined && !index && <Pending />}
      {rows && (
        <>
          {!rows.items.length && <small>当前页没有可备份的会话。</small>}
          {rows.items.map(item => (
            <label key={item.session_id} className="flex gap-3 items-start cursor-pointer">
              <input type="checkbox" className="mt-1" aria-label={'备份 ' + item.session_id}
                checked={checked.includes(item.session_id)}
                onChange={e => setChecked(e.target.checked ? [...checked, item.session_id] :
                  checked.filter(id => item.session_id !== id))} />
              <Branch item={item} />
            </label>
          ))}
          <label className="check-field"><input type="checkbox" checked={children}
            onChange={event => setChildren(event.target.checked)} />包括子分支</label>
          <div className="flex flex-wrap gap-3 items-end">
            <CopyNumber label="备份副本编号" value={copy} change={setCopy} />
            <button className="btn primary" disabled={!allowed('sessions.backup') || !checked.length || checked.length > 64}
              onClick={() => void preview('sessions.backup',
                { app, session_ids: checked, include_children: children, copy }, result => {
                  if (typeof result.backup_id === 'string' && result.verified === true) saved(result.backup_id)
                })}>备份所选会话</button>
            <small>已选 {checked.length} 项，包含关联分支后最多 64 项。</small>
          </div>
        </>
      )}
    </section>
  )
}
