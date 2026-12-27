import { useState } from 'react'
import type { Fields } from '../../contracts'
import { Notice, number, time } from '../../ui'
import { SnapshotUpload } from '../SnapshotUpload'
import { useAccess, useReport, type App } from './shared'

type Staged = { id: string; size: number; offset: number; complete: boolean; sha256: string; expires_at: number }
export function Snapshots({ app }: { app: App }) {
  const { allowed, preview, node } = useAccess(app)
  const [source, choose] = useState('auth-hub')
  const [receipt, setReceipt] = useState<Fields>()
  const files = useReport<{ files: Staged[] }>(app, 'catalog.uploads')
  if (!allowed('catalog.upload')) return <Notice>目标未授予目录快照导入权限。</Notice>
  return <section className="panel grid gap-3 p-4" aria-label="快照迁入">
    <h2>迁入公开目录 · {node.name}</h2>
    <p>只上传已停止写入的独立数据库或摘要索引。整个文件会交给目标，可能含敏感资料。请勿上传账号详情、令牌文件或不应交付的数据库。</p>
    <small>暂存有效期 10 分钟。只迁入所选应用的公开资料和待授权条目，已有记录保留。导入后请重新登录或补录密钥。</small>
    <SnapshotUpload label="独立目录快照" action="catalog.upload" app={app} />
    <label className="field">快照来源
      <select value={source} onChange={event => choose(event.target.value)}>
        <option value="auth-hub">Auth Hub · SQLite</option>
        <option value="cockpit-tools">Cockpit Tools · SQLite</option>
        <option value="cockpit-json">Cockpit Tools · JSON 摘要索引</option>
        <option value="cc-switch">CC Switch 供应商 · SQLite</option>
      </select>
    </label>
    {files?.failed && <Notice>无法读取暂存区，请重新核对。</Notice>}
    {files?.data?.files.map(file => <article className="grid gap-2" key={file.id}>
      <strong>{file.complete ? '摘要核验通过' : '暂存未完成'} · {number(file.offset)} / {number(file.size)} 字节</strong>
      <small className="mono">{file.sha256}</small><small>有效至 {time(file.expires_at)}</small>
      <div className="flex flex-wrap gap-2">
        <button className="btn" disabled={!file.complete || !allowed('catalog.import')}
          onClick={() => { setReceipt(undefined); void preview('catalog.import',
            { app, id: file.id, sha256: file.sha256, source }, setReceipt) }}>预演快照导入</button>
        <button className="btn" onClick={() => void preview('catalog.discard', { app, id: file.id })}>删除暂存</button>
      </div>
    </article>)}
    {receipt && <div role="status">新增 {String(receipt.inserted)} 项 · 重复 {String(receipt.duplicates)} 项 · 跳过 {String(receipt.skipped)} 项 · 已核实 {String(receipt.verified)} 项</div>}
  </section>
}
