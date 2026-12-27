import { useLayoutEffect, useRef, useState, type FormEvent } from 'react'
import { ActionFields } from '../action/Fields'
import { Result } from '../action/Result'
import { record, type Capability, type Schema } from '../contracts'
import type { Handlers } from '../custom-views/package/channel'
import { readFields, secret } from '../fields'
import { Notice } from '../ui'
import { identifier } from './catalog'
import type { Entry } from './packages'

interface Props extends Handlers {
  capability: Capability
  entry: Entry
  locked: boolean
}

// A third-party form cannot opt into native account workflows or secret
// fields by reusing the names of built-in capabilities or properties.
function compatible(schema: Schema) {
  if (!record(schema) || (schema.type && schema.type !== 'object')) return false
  const fields = Object.entries(schema.properties ?? {})
  return fields.length <= 64 && fields.every(([key, field]) => identifier(key) && record(field) &&
    !secret(key, field) && (!field.title || typeof field.title === 'string') &&
    (!field.description || typeof field.description === 'string') &&
    (!field.enum || (Array.isArray(field.enum) && field.enum.length <= 256))) &&
    (!schema.required || Array.isArray(schema.required))
}

export function PackageForm({ capability, entry, locked, query, preview }: Props) {
  const [result, setResult] = useState<unknown>()
  const [error, setError] = useState('')
  const request = useRef<AbortController | null>(null)
  const [reading, setReading] = useState(false)
  useLayoutEffect(() => () => request.current?.abort(), [])
  const schema = capability.input_schema ?? {}
  if (!compatible(schema)) return <Notice>该能力需要宿主表单不支持的输入，未发起操作。</Notice>
  const action = { app: entry.app, instance: entry.instance, plugin: entry.plugin,
    capability: { ...capability, id: '', input_schema: schema } }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (locked || request.current) return
    setResult(undefined)
    setError('')
    const controller = new AbortController()
    request.current = controller
    try {
      const input = readFields(schema, new FormData(event.currentTarget))
      if (preview) return preview(input)
      setReading(true)
      const value = await query(capability.id, input, controller.signal)
      if (!controller.signal.aborted) setResult(value)
    } catch {
      if (!controller.signal.aborted) setError('未完成查询，请检查输入、插件状态与授权。')
    } finally {
      request.current = null
      if (!controller.signal.aborted) setReading(false)
    }
  }
  return (
    <>
      <form autoComplete="off" className="grid gap-4" onSubmit={submit}>
        {capability.description && <p>{capability.description}</p>}
        <p className="helper">输入将提交给当前插件。请勿填写凭据。</p>
        <ActionFields request={{ action }} hub={false} reauthorize={false} />
        <div><button className="btn primary" disabled={locked || reading} type="submit">
          {preview ? '前往宿主预演' : reading ? '查询中…' : '查询'}
        </button></div>
      </form>
      {error && <Notice>{error}</Notice>}
      {result !== undefined && <div role="status"><Result value={result} schema={capability.output_schema} /></div>}
    </>
  )
}
