import { useEffect, useRef, useState } from 'react'
import type { Fields } from '../contracts'
import { Notice } from '../ui'
import type { App } from './providers/data'
import { useControl } from './control'

const chunk = 256 * 1024
const limit = 128 * 1024 * 1024

async function bytes(file: File, offset: number) {
  const data = new Uint8Array(await file.slice(offset, offset + chunk).arrayBuffer())
  let text = ''
  for (let i = 0; i < data.length; i += 8192) text += String.fromCharCode(...data.subarray(i, i + 8192))
  return btoa(text)
}

type Target = { action: 'catalog.upload'; app: App } | { action: 'pricing.upload'; app?: never }

// The module decides the staging space and action, never the browser user.
// No filename, path or contents are sent until the target issues a receipt.
export function SnapshotUpload({ action, app, label }: Target & { label: string }) {
  const { request, preview, refresh } = useControl()
  const pending = useRef<AbortController | undefined>(undefined)
  const field = useRef<HTMLInputElement>(null)
  const [file, select] = useState<File>()
  const [digest, setDigest] = useState('')
  const [progress, update] = useState<number>()
  const [problem, notify] = useState('')
  const busy = progress !== undefined
  useEffect(() => () => pending.current?.abort(), [])
  useEffect(() => {
    setDigest('')
    notify('')
    if (!file) return
    if (!file.size || file.size > limit) return notify('请选择单个非空文件，最大 128 MiB。')
    let active = true
    void file.arrayBuffer().then(buffer => crypto.subtle.digest('SHA-256', buffer)).then(hash => {
      if (active) setDigest(Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, '0')).join(''))
    }).catch(() => { if (active) notify('无法计算文件摘要，请使用安全浏览器环境。') })
    return () => { active = false }
  }, [file])

  async function send(file: File, sha256: string, receipt: Fields) {
    const controller = new AbortController()
    const { signal } = controller
    pending.current = controller
    update(0)
    notify('')
    try {
      const id = receipt.id
      if (typeof id !== 'string' || receipt.size !== file.size || receipt.sha256 !== sha256) throw new Error()
      for (let offset = 0; offset < file.size; offset += chunk) {
        const data = await bytes(file, offset)
        if (signal.aborted) return
        const result: Fields = await request<Fields>({ type: app ? 'catalog_upload' : 'pricing_upload', app, id, offset, data }, signal)
        const end = Math.min(file.size, offset + chunk)
        if (result.id !== id || result.offset !== end || result.complete !== (end === file.size)) throw new Error()
        update(Math.floor(end * 100 / file.size))
      }
      select(undefined)
      if (field.current) field.current.value = ''
    } catch {
      if (!signal.aborted) notify('未能核实完整快照，请删除未完成的暂存文件后重试。')
    } finally {
      if (!signal.aborted) {
        pending.current = undefined
        update(undefined)
        refresh()
      }
    }
  }

  return <div className="grid gap-2">
    <label className="field">{label}
      <input ref={field} type="file" disabled={busy} onChange={event => select(event.target.files?.[0])} />
    </label>
    {digest && <small className="mono">SHA-256 · {digest}</small>}
    <div><button className="btn primary" disabled={busy || !file || !digest}
      onClick={() => file && void preview(action, { app, size: file.size, sha256: digest },
        receipt => void send(file, digest, receipt))}>{busy ? '上传中 ' + progress + '%' : '核准暂存'}</button></div>
    {problem && <Notice>{problem}</Notice>}
  </div>
}
