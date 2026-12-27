import { useEffect, useRef, useState } from 'react'
import { FileUp, ShieldCheck } from 'lucide-react'
import type { Fields } from '../../contracts'
import { Notice, Panel, number, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { names, usePluginData, type PendingFile } from './model'

interface Part { id: string; offset: number; complete: boolean }

const chunk = 256 * 1024
const maxSize = 128 * 1024 * 1024

async function encoded(file: File, offset: number) {
  const data = new Uint8Array(await file.slice(offset, offset + chunk).arrayBuffer())
  let text = ''
  for (let i = 0; i < data.length; i += 8192) text += String.fromCharCode(...data.subarray(i, i + 8192))
  return btoa(text)
}

function Upload() {
  const { request, preview, allowed, refresh } = useControl()
  const [progress, setProgress] = useState<number>()
  const [file, setFile] = useState<File>()
  const [digest, setDigest] = useState('')
  const [problem, setProblem] = useState('')
  const active = useRef<AbortController | null>(null)
  const field = useRef<HTMLInputElement>(null)
  useEffect(() => () => active.current?.abort(), [])
  useEffect(() => {
    setDigest('')
    setProblem('')
    if (!file) return
    if (file.size < 1 || file.size > maxSize) {
      setProblem('请选择 1 字节到 128 MiB 的单个 v1 程序。')
      return
    }
    let mounted = true
    void file.arrayBuffer().then(data => crypto.subtle.digest('SHA-256', data)).then(hash => {
      if (mounted) setDigest(Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, '0')).join(''))
    }).catch(() => { if (mounted) setProblem('无法计算摘要，请使用安全浏览器环境并重新选择文件。') })
    return () => { mounted = false }
  }, [file])

  async function transfer(file: File, sha256: string, receipt: Fields) {
    const controller = new AbortController()
    active.current = controller
    setProgress(0)
    setProblem('')
    try {
      if (receipt.sha256 !== sha256 || receipt.size !== file.size || typeof receipt.id !== 'string')
        throw new Error('invalid receipt')
      for (let offset = 0; offset < file.size; offset += chunk) {
        const data = await encoded(file, offset)
        if (controller.signal.aborted) return
        const part: Part = await request<Part>(
          { type: 'upload', id: receipt.id, offset, data }, controller.signal,
        )
        const end = Math.min(file.size, offset + chunk)
        if (part.id !== receipt.id || part.offset !== end || part.complete !== (end === file.size))
          throw new Error('invalid offset')
        setProgress(Math.floor(end * 100 / file.size))
      }
      setFile(undefined)
      if (field.current) field.current.value = ''
    } catch {
      if (!controller.signal.aborted)
        setProblem('未收到完整上传回执。请核对目标暂存区，删除未完成的文件后再上传。')
    } finally {
      if (!controller.signal.aborted) {
        active.current = null
        setProgress(undefined)
        refresh()
      }
    }
  }

  if (!allowed('plugins.upload')) return null
  return (
    <Panel title="上传单文件程序" label="上传单文件程序">
      <div className="pm-section">
        <p>上限 128 MiB。上传后由目标核对 SHA-256，暂存十分钟，期间不会执行文件。</p>
        <input ref={field} type="file" aria-label="选择 v1 程序" disabled={progress != null}
          onChange={e => { setDigest(''); setFile(e.currentTarget.files?.[0]) }} />
        {file && <small>文件大小 {number(file.size)} 字节</small>}
        {digest && <code>SHA-256 {digest}</code>}
        {problem && <Notice>{problem}</Notice>}
        {progress != null ? <div role="status">正在暂存 · {progress}% <progress value={progress} max="100" /></div> :
          <button className="btn primary" disabled={!file || !digest}
            onClick={() => file && void preview('plugins.upload', { size: file.size, sha256: digest },
              receipt => void transfer(file, digest, receipt))}>
            <FileUp size={15} />暂存文件
          </button>}
      </div>
    </Panel>
  )
}

interface Catalog {
  source: string | null
  index_sha256: string
  plugins: { id: string; version: string; sha256: string; compatible: boolean; permissions: string[]; requires: string[] }[]
}

function TrustedCatalog() {
  const { preview, allowed } = useControl()
  const { data, error } = usePluginData<Catalog>('plugins.catalog')
  if (!allowed('plugins.catalog')) return null
  return (
    <Panel title="目标受信目录" label="目标受信目录">
      <div className="pm-section">
        {error ? <Notice>{managementError(error)}</Notice> : data?.source ? <>
          <p>来源 {data.source}</p>
          <code>目录摘要 {data.index_sha256}</code>
          {data.plugins.map(item => (
            <article className="pm-item" key={item.id + ':' + item.version}>
              <strong>{item.id} · {item.version}</strong>
              <code>SHA-256 {item.sha256}</code>
              <small>声明权限 {names(item.permissions)} · 依赖 {names(item.requires)}</small>
              {!item.compatible ? <Notice>清单不兼容，已阻止执行。</Notice> :
                <button className="btn" disabled={!allowed('plugins.discover')}
                  onClick={() => void preview('plugins.discover', {
                    kind: 'catalog', source: data.source, index_sha256: data.index_sha256,
                    id: item.id, version: item.version, sha256: item.sha256,
                  })}>核对目录程序</button>}
            </article>
          ))}
        </> : <small>{data ? '目标未配置可用目录。也可选择本地文件上传。' : '正在读取目录…'}</small>}
      </div>
    </Panel>
  )
}

function Staged({ item }: { item: PendingFile }) {
  const { preview, allowed } = useControl()
  const program = item.program
  const action = program?.action === 'upgrade' ? 'plugins.upgrade' : 'plugins.install'
  const ref = { id: item.id, sha256: item.sha256 }
  return (
    <article className="pm-item" aria-label={'暂存 ' + (program?.id || item.sha256)}>
      <div className="pm-row">
        <strong>{program ? program.id + ' · ' + program.version : item.source.source || '浏览器上传'}</strong>
        <small>{number(item.size)} 字节 · {time(item.expires_at)} 到期</small>
      </div>
      <code>SHA-256 {item.sha256}</code>
      {!item.complete ? <small>未完成 · 已接收 {number(item.offset)} 字节</small> :
        !item.inspected ? <small>摘要已核对 · 尚未执行</small> : !program ?
          <Notice>无法复核该程序，请删除暂存并重新核验。</Notice> : <>
          <small>已读取声明 · 实现 {names(program.capabilities.map(c => c.id))}</small>
          <small>声明权限 {names(program.permissions.proposed)} · 依赖 {names(program.requires.proposed)}</small>
          {program.current_version && <small>当前版本 {program.current_version} · 更新后需重新授权 {names(program.current_grants)}</small>}
          {!program.ready && <Notice>无法登记。请核对名称、作用域和契约。{Array.isArray(program.reason) ? names(program.reason) : program.reason}</Notice>}
        </>}
      <div className="pm-row">
        {item.complete && !item.inspected && <button className="btn primary" disabled={!allowed('plugins.discover')}
          onClick={() => void preview('plugins.discover', { kind: 'upload', ...ref })}>
          <ShieldCheck size={15} />核对并信任程序
        </button>}
        {program?.ready && <button className="btn primary" disabled={!allowed(action)}
          onClick={() => void preview(action, ref)}>{program.action === 'upgrade' ? '更新插件' : '安装插件'}</button>}
        {allowed('plugins.discard') && <button className="btn small"
          onClick={() => void preview('plugins.discard', { id: item.id })}>删除暂存</button>}
      </div>
    </article>
  )
}

export function Delivery({ pending }: { pending: PendingFile[] }) {
  return (
    <>
      <div className="pm-note">v1 程序通过执行代码返回声明。请独立核对来源和摘要，再允许它以本机服务账户运行。授权限制宿主回调，无法隔离文件系统和网络。</div>
      <div className="pm-grid"><Upload /><TrustedCatalog /></div>
      <Panel title="目标暂存区" label="目标暂存区">
        <div className="pm-section">
          {pending.length ? pending.map(item => <Staged key={item.id} item={item} />) :
            <small>暂无文件。已核验的声明会在此显示，安装后插件默认停用。</small>}
        </div>
      </Panel>
    </>
  )
}
