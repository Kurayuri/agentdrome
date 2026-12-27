import { useRef, useState } from 'react'
import { BookOpen, HardDrive, Import } from 'lucide-react'
import type { Fields } from '../contracts'
import { Empty, Notice } from '../ui'
import { download, readBundle } from './bundle'
import { ensure, page, receipt, results, storage } from './data'
import { ChangeReview, ImportDialog, StorageReview } from './Review'
import { Conversation, SearchList } from './Reading'
import {
  pageLimit, searchLimit, type Cursor, type Match, type Page, type Proposal, type Results,
  type Search, type Send, type Storage, type Summary,
} from './protocol'

export type Found = { search: Search; report: Results; back: Cursor[] }
export type Opened = { page: Page; offset: number; back: number[]; match: number | null }
type ActiveDialog = 'import' | { proposal: Proposal } | { storage: Storage }

const reference = ({ id, revision }: Summary) => ({ id, revision })

interface Management {
  target: string
  canEdit: boolean
  canExport: boolean
  preview(action: 'sessions.archive' | 'sessions.hide' | 'sessions.import', input: Fields, done: () => void): Promise<void>
}

export function Library({ send, signal, management }: { send: Send; signal: AbortSignal; management?: Management }) {
  const [found, setFound] = useState<Found>()
  const [opened, setOpened] = useState<Opened>()
  const [dialog, setDialog] = useState<ActiveDialog>()
  const [error, setError] = useState('')
  const [info, setInfo] = useState('')
  const [busy, setBusy] = useState('')
  const pending = useRef(false)

  function changed() {
    if (signal.aborted) return
    setFound(undefined)
    setOpened(undefined)
    setInfo('阅读器已更新。请重新检索以查看结果。')
  }

  // No query cache or background retries. Each button runs a single request.
  async function run(label: string, failure: string, work: () => Promise<void>) {
    if (pending.current || signal.aborted) return
    pending.current = true
    setBusy(label)
    setError('')
    setInfo('')
    try {
      await work()
    } catch {
      if (!signal.aborted) setError(failure)
    } finally {
      pending.current = false
      if (!signal.aborted) setBusy('')
    }
  }

  function search(input: Search, back: Cursor[]) {
    void run('正在检索会话…', '本次检索未完成。请检查会话目录或缩小检索范围后重试。', async () => {
      setOpened(undefined)
      setFound(undefined)
      const reply = await send({
        action: 'invoke', capability: 'sessions.search', input: { ...input, limit: searchLimit },
      })
      ensure(reply.status === 'ok')
      setFound({ report: results(reply.result, input), search: input, back })
    })
  }

  function read(item: Summary, offset: number, back: number[], match: number | null) {
    void run('正在读取对话…', '会话可能已变化或不可读。请重新检索。', async () => {
      setOpened(undefined)
      const reply = await send({
        action: 'invoke', capability: 'sessions.read', input: { ...reference(item), offset, limit: pageLimit },
      })
      ensure(reply.status === 'ok')
      setOpened({ page: page(reply.result, item, offset), offset, back, match })
    })
  }

  function change(item: Summary, action: 'archive' | 'hide') {
    void run('正在核对会话…', '会话或分类已变化，无法预览。请重新检索。', async () => {
      ensure(action !== 'hide' || item.origin === 'imported')
      const archived = action === 'archive' ? !item.archived : item.archived
      const hidden = action === 'hide' ? !item.hidden : item.hidden
      const capability = action === 'archive' ? 'sessions.archive' : 'sessions.hide'
      const input = { ...reference(item), ...(action === 'archive' ? { archived } : { hidden }) }
      if (management) return management.preview(capability, input, changed)
      const reply = await send({ action: 'invoke', capability, input })
      ensure(reply.status === 'preview' && typeof reply.operation_id === 'string' && reply.operation_id)
      const plan = receipt(reply.result)
      ensure(
        plan.action === action && plan.changed && plan.revision !== item.revision &&
        plan.id === item.id && plan.archived === archived && plan.hidden === hidden,
      )
      setDialog({ proposal: { receipt: plan, operation: reply.operation_id } })
    })
  }

  function upload(file: File) {
    void run('正在核对导入包…', '无法导入。请使用完整且不超过 2 MiB 的阅读器导出包。', async () => {
      const { bundle, digest } = await readBundle(file, signal)
      if (management) {
        setDialog(undefined)
        return management.preview('sessions.import', { bundle }, changed)
      }
      const reply = await send({ action: 'invoke', capability: 'sessions.import', input: { bundle } })
      ensure(reply.status === 'preview' && typeof reply.operation_id === 'string' && reply.operation_id)
      const plan = receipt(reply.result)
      ensure(
        plan.action === 'import' && plan.id === 'i-' + digest &&
        (!plan.changed || (!plan.hidden && !plan.archived)),
      )
      setDialog({ proposal: { receipt: plan, operation: reply.operation_id } })
    })
  }

  function confirm({ receipt: plan, operation }: Proposal) {
    if (!plan.changed) return
    void run('正在确认…', '本次操作结果无法核实。请先重新检索会话，确认当前状态后再决定是否重试。', async () => {
      // Discard the one-use preview even if a response is lost. The old
      // revision and the previously displayed body may no longer be current.
      setDialog(undefined)
      setFound(undefined)
      setOpened(undefined)
      const reply = await send({ action: 'confirm', operation_id: operation })
      ensure(reply.status === 'ok' && JSON.stringify(receipt(reply.result)) === JSON.stringify(plan))
      setInfo('阅读器已更新。请重新检索以查看结果。')
    })
  }

  function save(item: Summary) {
    if (item.partial) return
    void run('正在导出…', '会话可能已变化、未写完或超过 2 MiB 的导出限制。请重新检索或分页阅读。', async () => {
      const reply = await send({ action: 'invoke', capability: 'sessions.export', input: reference(item) })
      ensure(reply.status === 'ok' && !signal.aborted)
      download(reply.result, item)
      setInfo('已请求下载 JSON 文本包。文件含会话正文，请妥善保存。')
    })
  }

  function inspect() {
    void run('正在统计存储…', '未取得有效的清理预览。未删除任何文件。', async () => {
      const reply = await send({ action: 'invoke', capability: 'sessions.storage', input: {} })
      ensure(reply.status === 'ok')
      setDialog({ storage: storage(reply.result) })
    })
  }

  function close() {
    setDialog(undefined)
    setError('')
  }

  return (
    <>
      <div className="reader-bar">
        <div className="reader-line">
          <button type="button" className="btn" disabled={!!busy || management?.canEdit === false} onClick={() => {
            setError('')
            setInfo('')
            setDialog('import')
          }}>
            <Import size={16} /> 导入文本包
          </button>
          <button type="button" className="btn" disabled={!!busy} onClick={inspect}>
            <HardDrive size={16} /> 清理预览
          </button>
        </div>
        <small>只处理用户与助手的对话。导入、分类和隐藏不修改原始会话或用量历史。</small>
      </div>
      {error && !dialog && <Notice>{error}</Notice>}
      {(busy || info) && !dialog && <p className="helper" role="status">{busy || info}</p>}
      <div className={'reader-browse' + (opened ? ' reading' : '')}>
        <SearchList
          managed={!!management}
          found={found} busy={!!busy} search={search} selected={opened?.page.session.id}
          open={(item: Match) => read(item, item.match_index ?? 0, [], item.match_index)}
        />
        {opened ? (
          <Conversation
            managed={!!management}
            item={opened}
            canEdit={management?.canEdit}
            canExport={management?.canExport}
            busy={!!busy}
            close={() => setOpened(undefined)}
            navigate={(offset, back) => read(opened.page.session, offset, back, opened.match)}
            change={(action) => change(opened.page.session, action)}
            save={() => save(opened.page.session)}
          />
        ) : (
          <div className="panel reader-empty">
            <Empty icon={BookOpen} title={found ? '选择会话阅读' : '检索后选择会话'}>
              {found ? '选择左侧的搜索结果可从命中位置开始阅读。' : '输入关键词或会话 ID，也可留空检索。只在点击检索时扫描会话。'}
            </Empty>
          </div>
        )}
      </div>
      {dialog === 'import' ? (
        <ImportDialog error={error} busy={!!busy} close={close} upload={upload} target={management?.target} />
      ) : dialog && 'proposal' in dialog ? (
        <ChangeReview proposal={dialog.proposal} close={close} confirm={confirm} />
      ) : dialog ? (
        <StorageReview storage={dialog.storage} close={close} />
      ) : null}
    </>
  )
}
