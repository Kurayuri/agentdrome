import { useEffect, useState, type ReactNode } from 'react'
import { Fingerprint } from 'lucide-react'
import type { Fields } from '../../contracts'
import { useIdentity } from '../../identity/Identity'
import { Notice } from '../../ui'
import type { App } from '../providers/data'
import { useAccess } from '../useAccess'

export { useAccess, type App }

export function Gate({ children }: { children: ReactNode }) {
  const identity = useIdentity()
  const [problem, setProblem] = useState(false)
  if (identity.verified) return children
  return <div className="grid gap-3 justify-items-start">
    <p>访问此目标的敏感配置前，请再次验证管理员身份。</p>
    <button className="btn" disabled={identity.busy} onClick={() => {
      setProblem(false)
      void identity.reauthenticate().catch(() => setProblem(true))
    }}><Fingerprint size={16} />再次验证身份</button>
    {problem && <Notice>验证未完成，请重试。</Notice>}
  </div>
}

// A verification timeout unmounts the sensitive form while its reviewed
// operation may still be awaiting confirmation. Keep only the new aggregate
// message on this tab. Never retain a file, filter, price detail or cursor.
export function ReceiptGate({ children }: { children(report: (message: string) => void): ReactNode }) {
  const { verified } = useIdentity()
  const [message, report] = useState('')
  useEffect(() => { if (!verified) report('') }, [verified])
  return <Gate>
    {children(report)}
    {message && <p role="status">{message}</p>}
  </Gate>
}

export function Target({ app, choose }: { app: App; choose(value: App): void }) {
  return <label className="field">目标应用
    <select value={app} onChange={event => choose(event.target.value as App)}>
      <option value="codex">Codex</option>
      <option value="agy">Antigravity</option>
    </select>
  </label>
}

// These views may contain public profile labels or editable project text.
// Drop them on unmount or scope change, without retry or a shared cache.
export function useReport<T>(app: App | 'delegation-demo', action: string, input: Fields = {}, enabled = true) {
  const { query, allowed, epoch, node } = useAccess(app)
  const [result, setResult] = useState<{ key: string; data?: T; failed?: boolean }>()
  const form = JSON.stringify({ ...input, app })
  const key = JSON.stringify([node.id, action, form])
  const active = enabled && allowed(action, typeof input.instance === 'string' ? input.instance : 'default')
  useEffect(() => {
    if (!active) return
    const controller = new AbortController()
    const { signal } = controller
    void query<T>(action, JSON.parse(form), signal).then(data => {
      if (!signal.aborted) setResult({ key, data })
    }).catch(() => {
      if (!signal.aborted) setResult({ key, failed: true })
    })
    return () => controller.abort()
  }, [active, key, form, action, query, epoch])
  return active && result?.key === key ? result : undefined
}

export const toggle = (keys: string[], id: string) =>
  keys.includes(id) ? keys.filter(key => key !== id) : [...keys, id]
