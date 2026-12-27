import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import { LockKeyhole, ShieldCheck } from 'lucide-react'
import { ApiError } from '../../api'
import type { Fields } from '../../contracts'
import { Library } from '../../reader/Library'
import type { Send } from '../../reader/protocol'
import '../../reader/reader.css'
import { Notice, time } from '../../ui'
import { useAccess } from '../useAccess'

type Grant = { id: string; until: number; controller: AbortController }
const expired = '阅读权已过期、被撤销或无法核实，已清空本页对话。'
const app = 'codex'

// No persisted grant and no shared query cache. The target returns this
// page's handle only on the original confirmation, never on receipt replay.
export function Reading() {
  const { node, allowed, preview, query } = useAccess(app)
  const [seconds, setSeconds] = useState(300)
  const [permit, setPermit] = useState<Grant>()
  const [notice, setNotice] = useState('')
  const current = useRef<Grant | undefined>(undefined)
  const lock = useCallback((message = '') => {
    current.current?.controller.abort()
    current.current = undefined
    setPermit(undefined)
    setNotice(message)
  }, [])
  useLayoutEffect(() => {
    const leave = () => flushSync(() => lock(expired))
    window.addEventListener('pagehide', leave)
    window.addEventListener('offline', leave)
    return () => {
      window.removeEventListener('pagehide', leave)
      window.removeEventListener('offline', leave)
      current.current?.controller.abort()
      current.current = undefined
    }
  }, [lock])
  useEffect(() => {
    if (!permit) return
    const watch = new AbortController()
    const timeout = window.setTimeout(() => lock(expired), Math.max(0, permit.until * 1000 - Date.now()))
    let poll: number | undefined
    async function check(grant: Grant) {
      try {
        const signal = AbortSignal.any([watch.signal, grant.controller.signal, AbortSignal.timeout(4000)])
        const result = await query<Fields>('sessions.status', { app, grant_id: grant.id }, signal)
        if (watch.signal.aborted || current.current !== grant) return
        if (result.enabled !== true || result.expires_at !== grant.until || Date.now() >= grant.until * 1000)
          return lock(expired)
        poll = window.setTimeout(() => void check(grant), 2000)
      } catch {
        if (!watch.signal.aborted && current.current === grant) lock(expired)
      }
    }
    void check(permit)
    return () => {
      watch.abort()
      window.clearTimeout(timeout)
      window.clearTimeout(poll)
    }
  }, [permit, query, lock])

  function unlock(result: Fields) {
    const { enabled, grant_id, expires_at } = result
    if (enabled !== true || typeof grant_id !== 'string' || !/^[0-9a-f-]{36}$/.test(grant_id)
      || typeof expires_at !== 'number' || !Number.isSafeInteger(expires_at)
      || expires_at * 1000 <= Date.now() || expires_at * 1000 > Date.now() + 905_000) {
      return lock(expired)
    }
    const next = { id: grant_id, until: expires_at, controller: new AbortController() }
    current.current = next
    setNotice('')
    setPermit(next)
  }

  if (!allowed('sessions.open')) return <Notice>此节点未授予限时阅读权限。</Notice>
  if (!permit) return (
    <div className="grid gap-4 rounded-xl bg-white p-5 border border-slate-200">
      <div className="stack">
        <strong>限时阅读 · {node.name}</strong>
        <small>仅在本页查看目标节点默认 Codex 目录和阅读器副本中的对话。关闭页面、失去连接或到期后会清空内容。</small>
        <small>授权不包含原生备份、映射、恢复或续跑。另开阅读页会替换此管理员此前的阅读权。</small>
      </div>
      <div className="flex flex-wrap gap-3 items-end">
        <label className="field">阅读时长
          <select value={seconds} onChange={event => setSeconds(Number(event.target.value))}>
            <option value={30}>30 秒</option>
            <option value={60}>1 分钟</option>
            <option value={300}>5 分钟</option>
            <option value={900}>15 分钟</option>
          </select>
        </label>
        <button className="btn primary" onClick={() => void preview('sessions.open', { app, seconds }, unlock)}>
          <ShieldCheck size={16} />申请限时阅读
        </button>
      </div>
      {notice && <Notice>{notice}</Notice>}
    </div>
  )

  const { signal } = permit.controller
  const grant_id = permit.id
  const send: Send = async command => {
    if (command.action !== 'invoke' ||
      !['sessions.search', 'sessions.read', 'sessions.storage', 'sessions.export'].includes(command.capability)
      || signal.aborted || current.current !== permit || Date.now() >= permit.until * 1000) {
      throw new Error(expired)
    }
    try {
      const result = await query<Fields>(command.capability, { app, grant_id, input: command.input }, signal)
      if (signal.aborted || current.current !== permit || Date.now() >= permit.until * 1000) throw new Error(expired)
      return { status: 'ok', result, expires_at: permit.until }
    } catch (failure) {
      if (current.current === permit && (!(failure instanceof ApiError) || failure.code !== 'session_unavailable'))
        lock(expired)
      throw failure
    }
  }
  return (
    <div className="reader">
      <div className="reader-bar">
        <strong>{node.name} · 阅读至 {time(permit.until, false)}</strong>
        <button className="btn" onClick={() => void preview('sessions.close', { app, grant_id }, () => lock())}>
          <LockKeyhole size={15} />撤销本页阅读权
        </button>
      </div>
      <Library signal={signal} send={send} management={{
        target: node.name,
        canEdit: allowed('sessions.archive') && allowed('sessions.hide') && allowed('sessions.import'),
        canExport: allowed('sessions.export'),
        preview: async (action, input, done) => {
          if (signal.aborted || current.current !== permit || Date.now() >= permit.until * 1000) return lock(expired)
          await preview(action, { app, grant_id, input }, done)
        },
      }} />
    </div>
  )
}
