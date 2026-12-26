import { useState } from 'react'
import type { Provider } from './Accounts'
import { appName, findAction, record, type Fields } from './contracts'
import { useDashboard } from './dashboard'
import { Notice } from './ui'

const portableFields = ['name', 'app', 'protocol', 'model', 'base_url']

// Reject extra keys locally so a file containing credentials never reaches
// either the action preview or the host. The plugin validates every field too.
export function portable(value: unknown): value is Fields {
  if (!record(value) || Object.keys(value).length !== 2 || value.schema !== 1 ||
    !Array.isArray(value.records) || !value.records.length || value.records.length > 100) return false
  return value.records.every((row) => {
    if (!record(row) || Object.keys(row).length !== portableFields.length) return false
    for (const k of portableFields) {
      const v = row[k]
      if (typeof v !== 'string' || /(bearer |authorization:|api[_-]key=|token=|\bsk-)/i.test(v)) return false
    }
    if (!row.base_url) return row.protocol === 'native'
    try {
      const url = new URL(String(row.base_url))
      return !url.username && !url.password && !url.search && !url.hash
    } catch {
      return false
    }
  })
}

export function ProviderTransfer({ items }: { items: Provider[] }) {
  const { api, actions, launch, snapshot: { node } } = useDashboard()
  const importer = findAction(actions, 'provider.import')
  const exporter = findAction(actions, 'provider.export')
  const [error, setError] = useState('')
  const [pending, setPending] = useState(false)
  const [selection, setSelection] = useState<string[]>([])
  const local = items.filter((p) => !p.assigned)
  const ids = selection.filter((id) => local.some((p) => p.id === id))
  async function download() {
    if (!exporter || !ids.length || pending) return
    setError('')
    setPending(true)
    try {
      const result = await api.read(node.id, exporter, { ids }, AbortSignal.timeout(30000))
      if (!portable(result)) throw new Error('invalid portable bundle')
      const link = document.createElement('a')
      link.href = URL.createObjectURL(new Blob([JSON.stringify(result, null, 2)], { type: 'application/json' }))
      link.download = 'agentdrome-providers.json'
      link.click()
      setTimeout(() => URL.revokeObjectURL(link.href), 1000)
    } catch {
      setError('无法导出，请检查所选公开字段与插件状态。')
    } finally {
      setPending(false)
    }
  }
  async function load(file?: File) {
    if (!importer || !file) return
    setError('')
    try {
      if (file.size > 1024 * 1024) throw new Error('oversize bundle')
      const value: unknown = JSON.parse(await file.text())
      if (!portable(value)) throw new Error('invalid bundle')
      launch({ action: importer, fixed: true, input: value })
    } catch {
      setError('请选择本工具导出的无密钥 JSON 清单，最多 100 条、1 MiB。')
    }
  }
  return (
    <>
      <p className="panel-note">
        仅传输名称、应用、协议、模型与地址，请核对这些公开字段。导入会建立待授权的账号，不会复制密钥或自动启用。
      </p>
      <div className="grid gap-3 px-5 pb-4">
        {error && <Notice>{error}</Notice>}
        {exporter && (
          <>
            <fieldset className="check-group">
              <legend>选择要导出的供应商</legend>
              {local.map((p) => (
                <label key={p.id} className="check-field">
                  <input type="checkbox" checked={ids.includes(p.id)}
                    disabled={!ids.includes(p.id) && ids.length >= 100}
                    onChange={(e) => setSelection(e.target.checked ? [...ids, p.id] : ids.filter((id) => id !== p.id))} />
                  {appName(p.app)} · {p.name} · {p.model}
                </label>
              ))}
            </fieldset>
            <div>
              <button className="btn small" onClick={download} disabled={!ids.length || pending || !node.online}>
                导出已选 {ids.length} 条
              </button>
            </div>
          </>
        )}
        {importer && (
          <label className="field">
            导入公开配置
            <input type="file" accept=".json,application/json" onChange={(e) => {
              void load(e.target.files?.[0])
              e.target.value = ''
            }} />
          </label>
        )}
      </div>
    </>
  )
}
