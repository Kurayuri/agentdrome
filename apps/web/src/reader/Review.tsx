import { useRef, useState, type FormEvent } from 'react'
import { Modal, Notice, number } from '../ui'
import type { Counts, Proposal, Storage } from './protocol'

type Dialog = { close: () => void }

export function ImportDialog({ close, error, busy, upload, target }: Dialog & {
  target?: string
  error: string
  busy: boolean
  upload: (file: File) => void
}) {
  const field = useRef<HTMLInputElement>(null)
  const [selected, setSelected] = useState(false)
  function preview(e: FormEvent) {
    e.preventDefault()
    const file = field.current?.files?.[0]
    if (!field.current || !file || busy) return
    field.current.value = ''
    setSelected(false)
    upload(file)
  }
  return (
    <Modal title="导入阅读副本" onClose={close} busy={busy}>
      <form method="post" onSubmit={preview}>
        <div className="modal-body">
          <p>选择本阅读器导出的 JSON 文本包，最大 2 MiB。请只使用有权读取的对话。</p>
          <small>预览时将对话交给{target ? '目标节点「' + target + '」的' : '本机'}阅读器核对。确认后新增独立副本，不覆盖原始会话或已有副本。</small>
          <label className="field">
            文本包
            <input
              ref={field} type="file" accept=".json,application/json" required disabled={busy}
              onChange={(e) => setSelected(!!e.target.files?.length)}
            />
          </label>
          {error && <Notice>{error}</Notice>}
        </div>
        <footer>
          <button type="button" className="btn" onClick={close} disabled={busy}>取消</button>
          <button className="btn primary" disabled={!selected || busy}>{busy ? '正在核对…' : '预览导入'}</button>
        </footer>
      </form>
    </Modal>
  )
}

export function ChangeReview({ proposal, close, confirm }: Dialog & {
  proposal: Proposal
  confirm: (proposal: Proposal) => void
}) {
  const { receipt } = proposal
  const labels = {
    import: '导入副本',
    archive: receipt.archived ? '归档' : '取消归档',
    hide: receipt.hidden ? '隐藏副本' : '恢复显示',
  }
  const notes = {
    import: '确认后将完整对话保存到本机阅读器。副本会在锁定或撤销访问码后保留。',
    archive: '仅更改阅读器的归档分类。原生目录中的会话不会被移动。',
    hide: receipt.hidden
      ? '隐藏的导入副本保留在阅读器内，可在「已隐藏」中恢复，并列入清理预览。'
      : '副本将重新出现在普通检索结果中，并从清理候选中移除。',
  }
  return (
    <Modal title={'预览' + labels[receipt.action]} onClose={close}>
      <div className="modal-body">
        <p>{receipt.changed ? notes[receipt.action] : '已存在相同副本，保留原有内容及分类，无需再次导入。'}</p>
        <dl className="result">
          <div className="wide"><dt>阅读器条目</dt><dd className="mono">{receipt.id}</dd></div>
          <div><dt>归档分类</dt><dd>{receipt.archived ? '已归档' : '未归档'}</dd></div>
          <div><dt>可见性</dt><dd>{receipt.hidden ? '已隐藏' : '可见'}</dd></div>
        </dl>
        <small>原始会话和用量历史保持不变。</small>
      </div>
      <footer>
        <button type="button" className="btn" onClick={close}>{receipt.changed ? '取消' : '关闭'}</button>
        {receipt.changed && (
          <button className="btn primary" onClick={() => confirm(proposal)}>确认{labels[receipt.action]}</button>
        )}
      </footer>
    </Modal>
  )
}

function Usage({ counts, label }: { counts: Counts; label: string }) {
  return (
    <div className="wide">
      <dt>{label}</dt>
      <dd>{number(counts.files)} 个文件 · {number(counts.bytes)} 字节</dd>
    </div>
  )
}

export function StorageReview({ storage, close }: Dialog & { storage: Storage }) {
  return (
    <Modal title="清理预览" onClose={close}>
      <div className="modal-body">
        <p>仅统计文件。候选范围限已隐藏的导入副本，此处不会删除任何内容。</p>
        <dl className="result">
          <Usage label="本机原生会话" counts={storage.live} />
          <Usage label="全部导入副本" counts={storage.imported} />
          <Usage label="其中可清理的隐藏副本" counts={storage.candidates} />
        </dl>
        {storage.skipped > 0 && <Notice>跳过 {number(storage.skipped)} 项，统计可能不完整。</Notice>}
        <small>要恢复隐藏的副本，将检索范围切换为「已隐藏」，打开对话后选择「恢复显示」。</small>
      </div>
      <footer><button className="btn primary" onClick={close}>关闭</button></footer>
    </Modal>
  )
}
