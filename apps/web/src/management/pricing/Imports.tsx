import { useState } from 'react'
import type { Fields } from '../../contracts'
import { Notice, number, time } from '../../ui'
import { SnapshotUpload } from '../SnapshotUpload'
import { useControl } from '../control'
import { managementError } from '../review'
import { useReport } from './model'

type File = { id: string; sha256: string; complete: boolean; offset: number; size: number; expires_at: number }
type Choice = { selected: boolean; central: boolean; offset: string }

export function Imports() {
  const { node, local, preview } = useControl()
  const [config, set] = useState<Record<string, Choice>>({})
  const [receipt, read] = useState<Fields>()
  const { data, error } = useReport<{ files: File[] }>('pricing.files')
  const files = data?.files ?? []
  const selected = files.filter(f => f.complete && config[f.id]?.selected)
  return <>
    <h2>迁入旧版用量与配额</h2>
    <p>请从已停止写入的旧版 cc-switch 或计量服务导出完整 SQLite 副本。整个文件会交付给 {node.name}，请检查敏感内容和目标授权。</p>
    <small>单个文件最多 128 MiB，最多同时暂存四份，10 分钟后过期。暂存不写账本。合并成功后清除所选副本。</small>
    <SnapshotUpload label="旧账本 SQLite 副本" action="pricing.upload" />
    {error && <Notice>{managementError(error)}</Notice>}
    <form className="grid gap-3" onSubmit={e => {
      e.preventDefault()
      const files = selected.map(({ id, sha256 }) => {
        const { central, offset } = config[id]
        return { id, sha256, central, utc_offset_minutes: offset === '' ? undefined : Number(offset) }
      })
      read(undefined)
      void preview('pricing.import', { files }, read)
    }}>
      {files.map(file => {
        const row = config[file.id] ?? { selected: false, central: false, offset: '' }
        const update = (patch: Partial<Choice>) => set({ ...config, [file.id]: { ...row, ...patch } })
        return <article key={file.id} className="grid gap-2 rounded-md bg-slate-50 p-3">
          <label className="flex gap-2 items-center">
            <input type="checkbox" checked={row.selected} disabled={!file.complete} onChange={e => update({ selected: e.target.checked })} />
            {file.complete ? '合并已核实账本' : '上传未完成'}
          </label>
          <small>SHA-256 {file.sha256}</small>
          <small>{number(file.offset)} / {number(file.size)} 字节 · 有效至 {time(file.expires_at)}</small>
          <div className="flex flex-wrap items-end gap-2">
            {local.id === node.id && node.role === 'hub' && <label className="field">节点归属
              <select value={row.central ? 'central' : 'local'} onChange={e => update({ central: e.target.value === 'central' })}>
                <option value="local">单机账本归本机</option><option value="central">中心账本保留原节点</option>
              </select>
            </label>}
            <label className="field">日汇总 UTC 偏移（分钟）
              <input type="number" placeholder="无日汇总可留空" min="-840" max="840" step="1" value={row.offset}
                onChange={e => update({ offset: e.target.value })} />
            </label>
            <button type="button" className="btn" onClick={() => void preview('pricing.discard', { id: file.id })}>删除账本副本</button>
          </div>
        </article>
      })}
      {!!files.length && <div><button className="btn primary" disabled={!selected.length} type="submit">预演合并账本</button></div>}
    </form>
    {receipt && <p role="status">已合并账本 · 新增 {String(receipt.inserted)} · 更新 {String(receipt.updated)} · 重复 {String(receipt.duplicates)}
      {' '}· 冲突 {String(receipt.conflicts)} · 核实 {String(receipt.verified)} 条</p>}
  </>
}
