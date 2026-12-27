import { useEffect, useState } from 'react'
import { Fingerprint, Send, Unplug } from 'lucide-react'
import { useIdentity } from '../../identity/Identity'
import { Notice, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { granted, target, type Instance, type Run } from './types'

interface Output {
  run: Run
  lines: { source: 'status' | 'user' | 'assistant'; at: number; text: string }[]
  truncated: boolean
}

const sources = { status: '状态', user: '你', assistant: 'Codex' }

// Never put transcript content into a query cache. Poll only this explicitly
// attached incarnation and forget all text on disconnect or loss of access.
function Transcript({ item, run }: { item: Instance; run: Run }) {
  const { query, epoch, allowed, preview, scopes } = useControl()
  const [output, setOutput] = useState<Output>()
  const [error, setError] = useState('')
  const [text, setText] = useState('')
  const { app, id } = item
  useEffect(() => {
    const controller = new AbortController()
    const { signal } = controller
    let timer: number | undefined
    async function poll() {
      try {
        const result = await query<Output>('instances.output', { app, instance: id, run: run.id }, signal)
        if (signal.aborted) return
        if (result.run?.id !== run.id || !Array.isArray(result.lines)
          || !result.lines.every(row => typeof row.text === 'string' && Object.hasOwn(sources, row.source))) {
          throw new Error('输出与当前进程不匹配。')
        }
        setError('')
        setOutput(result)
        timer = window.setTimeout(poll, result.run.busy ? 800 : result.run.running ? 1800 : 4000)
      } catch (failure) {
        if (!signal.aborted) {
          setOutput(undefined)
          setError(managementError(failure))
        }
      }
    }
    void poll()
    return () => {
      controller.abort()
      window.clearTimeout(timer)
    }
  }, [app, id, run.id, run.running, query, epoch])

  if (error) return <Notice>{error} 请断开后重新核对。</Notice>
  if (!output) return <Pending />
  const valid = text.trim().length > 0 && new TextEncoder().encode(text).length <= 4096
    && !/[\u0000-\u0008\u000b-\u001f\u007f]/.test(text)
  const canSend = output.run.running && !output.run.busy && run.running && !run.busy
  return (
    <div className="grid min-w-0 gap-3">
      <div role="log" aria-label="本次实例输出" tabIndex={0}
        className="grid max-h-72 gap-3 overflow-auto rounded-lg bg-slate-950 p-4 text-sm text-slate-100">
        {output.truncated && <span>较早的输出已释放。</span>}
        {output.lines.map(({ source, at, text }, index) => (
          <div key={index} className="min-w-0">
            <div className="mb-1 text-xs text-slate-300">{sources[source]} · {time(at, false)}</div>
            <div className="whitespace-pre-wrap [overflow-wrap:anywhere]">{text}</div>
          </div>
        ))}
        {output.run.busy && <span role="status">客户端正在处理消息…</span>}
      </div>
      {item.mode === 'interactive' && output.run.running && (allowed('instances.send') && granted(scopes, 'instances.interact', id) ? (
        <form className="grid min-w-0 gap-2" onSubmit={event => {
          event.preventDefault()
          if (!valid || !canSend) return
          void preview('instances.send', { ...target(item), text }, () => setText(''))
        }}>
          <label className="field">发送给客户端的文字
            <textarea rows={3} value={text} maxLength={4096} autoComplete="off" spellCheck={false}
              placeholder="请勿输入密钥或登录信息" onChange={event => setText(event.target.value)} />
          </label>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <small>每次发送均需确认，可能产生费用。{text && !valid && '请填写 1 至 4096 字节有效文字。'}</small>
            <button className="btn small primary" disabled={!canSend || !valid}><Send size={14} />预演发送</button>
          </div>
        </form>
      ) : <small>目标未委托发送消息的权限。</small>)}
    </div>
  )
}

export function Connection({ item, run }: { item: Instance; run: Run }) {
  const { allowed, scopes } = useControl()
  const identity = useIdentity()
  const [connected, setConnected] = useState(false)
  const [failed, setFailed] = useState(false)
  const authorized = allowed('instances.output') && granted(scopes, 'instances.output', item.id)
  const enabled = identity.verified && authorized
  useEffect(() => { if (!enabled) setConnected(false) }, [enabled])
  if (!authorized) return <small>目标未委托输出读取权限。</small>
  if (!enabled || !connected) return (
    <div className="flex flex-wrap items-center gap-2">
      <button className="btn small" disabled={identity.busy} onClick={async () => {
        setFailed(false)
        try {
          if (!identity.verified) await identity.reauthenticate()
          setConnected(true)
        } catch { setFailed(true) }
      }}>
        {!enabled && <Fingerprint size={14} />}
        {!enabled ? '验证后连接' : run.running ? '连接输出' : '查看输出'}
      </button>
      <small>{failed ? '验证未完成，请重试。' : '仅保留最近一次启动的临时输出。'}</small>
    </div>
  )
  return (
    <div className="grid min-w-0 gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <button className="btn small" onClick={() => setConnected(false)}><Unplug size={14} />断开连接</button>
        <small>断开仅关闭当前视图，运行中的客户端会保留。</small>
      </div>
      <Transcript item={item} run={run} />
    </div>
  )
}
