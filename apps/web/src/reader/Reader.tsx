import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from 'react'
import { flushSync } from 'react-dom'
import { LockKeyhole, ShieldCheck } from 'lucide-react'
import { ApiError } from '../api'
import { record } from '../contracts'
import { useDashboard } from '../dashboard'
import { Notice, Panel } from '../ui'
import { readerVersion, type LibraryReply, type Send } from './protocol'
import { Library } from './Library'
import './reader.css'

const locked = '阅读授权已失效或无法核实，已清空本页会话与访问码。'
type Grant = { access: string; controller: AbortController; until: number }

export default function Reader() {
  const { snapshot, local, switchTo, openManagement } = useDashboard()
  if (openManagement) return (
    <Panel title="会话与迁移" extra={
      <button className="btn primary small" onClick={() => openManagement('sessions')}>管理会话与迁移</button>
    }>
      <p className="panel-note">当前设备为 {snapshot.node.name}。阅读正文需限时授权，关闭阅读页后清空本页内容。
        备份、恢复和续跑各自需要确认，恢复不会自动发送历史消息。</p>
    </Panel>
  )
  if (snapshot.node.id !== local.id)
    return (
      <Notice>
        会话正文只在对应机器的本机控制台中开放。当前正在查看远程节点。
        <button className="link" onClick={() => switchTo(local)}>返回本机</button>
      </Notice>
    )
  const version = readerVersion(snapshot)
  if (!version || !snapshot.node.online || !local.online)
    return <Notice>本机会话阅读器不可用。请检查本机连接、宿主版本与内置 reader 插件的启用状态。</Notice>
  return <Access key={local.id + ':' + version} />
}

function enabled(reply: LibraryReply, until: number) {
  return reply.status === 'ok' && record(reply.result) && reply.result.enabled === true &&
    reply.expires_at === until && until * 1000 > Date.now()
}

function Access() {
  const { api, local, snapshot } = useDashboard()
  const field = useRef<HTMLInputElement>(null)
  const current = useRef<Grant | null>(null)
  const [permit, setPermit] = useState<{ signal: AbortSignal; until: number }>()
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')

  const discard = useCallback(() => {
    if (field.current) field.current.value = ''
    const grant = current.current
    if (!grant) return
    current.current = null
    grant.access = ''
    grant.controller.abort()
  }, [])

  const lock = useCallback((reason = '') => {
    discard()
    setPermit(undefined)
    setBusy(false)
    setNotice(reason)
  }, [discard])

  useLayoutEffect(() => {
    // Clear before the browser takes a back/forward cache snapshot.
    const leave = () => flushSync(() => lock())
    window.addEventListener('pagehide', leave)
    return () => {
      window.removeEventListener('pagehide', leave)
      discard()
    }
  }, [discard, lock])

  async function unlock(event: FormEvent) {
    event.preventDefault()
    if (!field.current || current.current) return
    const grant = { access: field.current.value.trim(), controller: new AbortController(), until: 0 }
    field.current.value = ''
    if (!/^[0-9a-f]{64}$/.test(grant.access)) {
      setNotice('请输入本机生成的 64 位临时访问码。')
      return
    }
    current.current = grant
    setBusy(true)
    setNotice('')
    try {
      const { signal } = grant.controller
      const reply = await api.library(grant.access, { action: 'status' }, signal)
      if (current.current !== grant) return
      const until = reply.expires_at
      if (!Number.isSafeInteger(until) || until * 1000 > Date.now() + 3_605_000 || !enabled(reply, until))
        return lock(locked)
      grant.until = until
      setPermit({ until, signal })
      setBusy(false)
    } catch {
      if (current.current === grant) lock(locked)
    }
  }

  useEffect(() => {
    const grant = current.current
    if (!permit || !grant || grant.controller.signal !== permit.signal) return
    let checking = false
    // This endpoint reads only the grant. No scan, search or session read
    // runs on mount, focus, host refresh, or a timer.
    async function check() {
      if (!grant || current.current !== grant || checking) return
      if (Date.now() >= grant.until * 1000) return lock(locked)
      checking = true
      try {
        const signal = AbortSignal.any([grant.controller.signal, AbortSignal.timeout(8000)])
        const reply = await api.library(grant.access, { action: 'status' }, signal)
        if (current.current === grant && !enabled(reply, grant.until)) lock(locked)
      } catch {
        if (current.current === grant) lock(locked)
      } finally {
        checking = false
      }
    }
    const expire = window.setTimeout(() => {
      if (current.current === grant) lock(locked)
    }, Math.max(0, permit.until * 1000 - Date.now()))
    const poll = window.setInterval(check, 5000)
    window.addEventListener('focus', check)
    return () => {
      window.clearTimeout(expire)
      window.clearInterval(poll)
      window.removeEventListener('focus', check)
    }
  }, [api, lock, permit])

  const send: Send = async (command) => {
    // A late file read or response from a previous grant cannot use a new one.
    const grant = current.current
    if (!grant || grant.controller.signal !== permit?.signal) throw new Error()
    if (grant.until * 1000 <= Date.now()) {
      lock(locked)
      throw new Error()
    }
    try {
      const reply = await api.library(grant.access, command, grant.controller.signal)
      if (current.current !== grant) throw new Error()
      if (reply.expires_at !== grant.until || grant.until * 1000 <= Date.now()) {
        lock(locked)
        throw new Error()
      }
      return reply
    } catch (error) {
      if (current.current === grant && error instanceof ApiError &&
          ['unauthorized', 'forbidden'].includes(error.code)) lock(locked)
      throw error
    }
  }

  if (permit)
    return (
      <div className="reader">
        <div className="reader-bar">
          <div className="reader-line">
            <ShieldCheck size={17} />
            <strong>{local.name} · 本机 Codex</strong>
            <small>授权至 {new Date(permit.until * 1000).toLocaleString('zh-CN', { hour12: false })}</small>
          </div>
          <button type="button" className="btn small" onClick={() => lock()}>
            <LockKeyhole /> 锁定并清空
          </button>
        </div>
        <Library send={send} signal={permit.signal} />
      </div>
    )

  return (
    <section className="panel reader reader-gate">
      <div className="reader-line">
        <LockKeyhole size={20} />
        <h2>本机 Codex 会话</h2>
      </div>
      <p>
        阅读会话正文需要单独授权。请在 {local.name} 的本机终端使用相同的数据目录，运行下方命令。
        访问码在有效期内允许检索、阅读、导入导出和更改阅读器分类。
      </p>
      <pre>agentdrome reader allow --minutes 15 --apply</pre>
      {local.online && snapshot.plugins.some(p=>p.builtin&&p.enabled&&p.status==='ready'&&p.manifest.id==='session-migration')&&(
        <details>
          <summary>备份、恢复和续跑原生会话</summary>
          <p>原生备份可能包含工具结果和私密信息。请在本机停止写入后，从终端选择会话和映射。恢复到独立目录后再核对登录。</p>
          <pre>agentdrome invoke session_migration.list --app codex</pre>
          <pre>agentdrome session-resume --help</pre>
          <p>阅读器访问码不授予原生迁移权限。续跑需要另行预演并在终端确认。</p>
        </details>
      )}
      {notice && <Notice>{notice}</Notice>}
      <form className="reader-unlock" method="post" autoComplete="off" onSubmit={unlock}>
        <label className="field">
          临时访问码
          <input ref={field} required type="password" autoComplete="off" spellCheck={false}
            disabled={busy} placeholder="粘贴 result.access" />
        </label>
        <button className="btn primary" disabled={busy}>{busy ? '核对中…' : '解锁阅读器'}</button>
      </form>
      <p className="helper">
        解锁时只核对权限。页面不会将正文、搜索词或访问码保存到浏览器存储中，离开或锁定后清空。
        锁定不会撤销访问码。要提前撤销，在本机执行以下命令。
      </p>
      <pre>agentdrome reader revoke --apply</pre>
    </section>
  )
}
