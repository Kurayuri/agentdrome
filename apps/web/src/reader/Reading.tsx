import { useEffect, useRef, useState, type FormEvent } from 'react'
import { Archive, ArchiveRestore, ArrowLeft, Download, Eye, EyeOff, Search as SearchIcon } from 'lucide-react'
import { number } from '../ui'
import { scopes, type Cursor, type Match, type Scope, type Search, type Summary } from './protocol'
import type { Found, Opened } from './Library'

const time = (at: number) =>
  new Date(at * 1000).toLocaleString('zh-CN', { dateStyle: 'medium', timeStyle: 'short', hour12: false })

function excerpt(item: Match) {
  const line = item.snippet.trimStart()
  if (item.match_index !== null || !line.startsWith(item.title)) return line
  return line.slice(item.title.length).trimStart()
}

function Tags({ item, managed }: { item: Summary; managed?: boolean }) {
  return (
    <span className="reader-tags">
      <span>{item.origin === 'live' ? (managed ? '目标会话' : '本机会话') : '导入副本'}</span>
      {item.archived && <span>已归档</span>}
      {item.hidden && <span>已隐藏</span>}
      {item.partial && <span>末行未写完</span>}
    </span>
  )
}

type SearchProps = {
  managed?: boolean
  found?: Found
  selected?: string
  busy: boolean
  search: (input: Search, back: Cursor[]) => void
  open: (match: Match) => void
}

export function SearchList({ found, selected, busy, search, open, managed }: SearchProps) {
  const [query, setQuery] = useState('')
  const [scope, setScope] = useState<Scope>('all')
  function submit(e: FormEvent) {
    e.preventDefault()
    search({ query: query.trim(), scope, offset: 0, scan_offset: 0 }, [])
  }
  function previous() {
    if (!found?.back.length) return
    search({ ...found.search, ...found.back[found.back.length - 1] }, found.back.slice(0, -1))
  }
  function next() {
    if (!found) return
    const { report, search: input, back } = found
    const { offset, scan_offset } = input
    if (report.next_offset !== null)
      search({ ...input, offset: report.next_offset }, [...back, { offset, scan_offset }])
    else if (report.next_scan_offset !== null)
      search({ ...input, offset: 0, scan_offset: report.next_scan_offset }, [...back, { offset, scan_offset }])
  }
  return (
    <section className="panel reader-list" aria-label="会话检索">
      <form method="post" onSubmit={submit} autoComplete="off">
        <label className="field">
          {managed ? '检索目标会话' : '检索本机会话'}
          <input
            type="search" placeholder="关键词或会话 ID" maxLength={256} value={query}
            onChange={(e) => setQuery(e.target.value)} spellCheck={false}
          />
        </label>
        <div className="reader-line">
          <select aria-label="检索范围" value={scope} onChange={(e) => setScope(e.target.value as Scope)}>
            {Object.entries(scopes).map(([id, label]) => <option value={id} key={id}>{label}</option>)}
          </select>
          <button className="btn primary" disabled={busy}><SearchIcon size={15} /> 检索</button>
        </div>
        {!found && <small>留空检索全部。标题和片段可能含敏感信息，仅在此页显示。</small>}
      </form>
      {found && (
        <>
          <div className="reader-total" role="status">
            <strong>本批找到 {number(found.report.total)} 条</strong>
            <small>
              {scopes[found.search.scope]}{found.search.query && ' · ' + found.search.query}
              {found.report.skipped > 0 && ' · 已跳过 ' + number(found.report.skipped) + ' 项'}
            </small>
            {found.report.next_scan_offset !== null && <small>还有较早的文件可继续检索。</small>}
          </div>
          <ul>
            {found.report.items.map((item) => (
              <li key={item.id}>
                <button
                  type="button" aria-pressed={selected === item.id} disabled={busy}
                  className="reader-hit" onClick={() => open(item)}
                >
                  <span className="reader-line">
                    <Tags item={item} managed={managed} />
                    <small>{number(item.messages)} 条消息</small>
                  </span>
                  <strong dir="auto">{item.title}</strong>
                  <span className="reader-snippet" dir="auto">{excerpt(item)}</span>
                  <small>
                    {time(item.updated_at)}
                    {item.match_index !== null && ' · 命中第 ' + number(item.match_index + 1) + ' 条'}
                  </small>
                </button>
              </li>
            ))}
          </ul>
          <div className="reader-line reader-pages">
            <button type="button" className="btn small" disabled={busy || !found.back.length} onClick={previous}>
              上一页
            </button>
            {!!found.report.items.length && (
              <small>
                {number(found.search.offset + 1)}–{number(found.search.offset + found.report.items.length)}
              </small>
            )}
            <button type="button" className="btn small" onClick={next}
              disabled={busy || (found.report.next_offset === null && found.report.next_scan_offset === null)}>
              {found.report.next_offset === null && found.report.next_scan_offset !== null ? '检索下一批' : '下一页'}
            </button>
          </div>
        </>
      )}
    </section>
  )
}

type ReadingProps = {
  managed?: boolean
  item: Opened
  canEdit?: boolean
  canExport?: boolean
  busy: boolean
  close: () => void
  change: (action: 'archive' | 'hide') => void
  save: () => void
  navigate: (offset: number, back: number[]) => void
}

export function Conversation({ item, busy, close, change, save, navigate, managed, canEdit = true, canExport = true }: ReadingProps) {
  const { page: { session, messages, next_offset }, offset, back, match } = item
  const title = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    title.current?.focus()
  }, [item])
  function jump(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const field = e.currentTarget.elements.namedItem('message') as HTMLInputElement
    const to = field.valueAsNumber - 1
    if (Number.isInteger(to) && to >= 0 && to < session.messages && to !== offset) navigate(to, [])
  }
  const ArchiveIcon = session.archived ? ArchiveRestore : Archive
  const HideIcon = session.hidden ? Eye : EyeOff
  return (
    <article className="panel reader-conversation" aria-label="会话正文">
      <header>
        <div className="reader-bar">
          <button type="button" className="link" onClick={close} disabled={busy}>
            <ArrowLeft size={16} /> 返回结果
          </button>
          <Tags item={session} managed={managed} />
        </div>
        <h2 ref={title} tabIndex={-1} dir="auto">{session.title}</h2>
        <details>
          <summary>会话信息 · {time(session.updated_at)}</summary>
          <div>会话 ID · <code>{session.session_id}</code></div>
          {session.parent_id && <div>父会话 ID · <code>{session.parent_id}</code></div>}
          <div>{number(session.bytes)} 字节 · {number(session.messages)} 条消息</div>
          {session.origin === 'live' && <div>原始目录 · {session.native_archived ? '已归档' : '未归档'}</div>}
        </details>
        <div className="reader-line">
          <button type="button" className="btn small" disabled={busy || !canEdit} onClick={() => change('archive')}>
            <ArchiveIcon /> {session.archived ? '取消归档' : '归档'}
          </button>
          {session.origin === 'imported' && (
            <button type="button" className="btn small" disabled={busy || !canEdit} onClick={() => change('hide')}>
              <HideIcon /> {session.hidden ? '恢复显示' : '隐藏副本'}
            </button>
          )}
          <button type="button" className="btn small" disabled={busy || session.partial || !canExport} onClick={save}>
            <Download /> 导出 JSON
          </button>
        </div>
        <small>
          {session.partial
            ? '末行尚未写完，仅显示已完成的消息。暂不能导出。'
            : '导出会下载完整对话文本，可能含有敏感信息。请妥善保管文件。'}
        </small>
      </header>
      <div className="reader-pages reader-bar">
        <div className="reader-line">
          <button
            type="button" className="btn small" disabled={busy || !offset}
            onClick={() => navigate(back.at(-1) ?? 0, back.slice(0, -1))}
          >
            {back.length ? '上一页消息' : '从头阅读'}
          </button>
          <span>{number(offset + 1)}–{number(offset + messages.length)} / {number(session.messages)}</span>
          <button
            type="button" className="btn small" disabled={busy || next_offset === null}
            onClick={() => next_offset !== null && navigate(next_offset, [...back, offset])}
          >
            下一页消息
          </button>
        </div>
        <form className="reader-line" onSubmit={jump} autoComplete="off" method="post">
          {match !== null && (
            <button type="button" className="link" disabled={busy || offset === match} onClick={() => navigate(match, [])}>
              定位命中
            </button>
          )}
          <label>
            第
            <input
              type="number" name="message" aria-label="消息序号" inputMode="numeric"
              min="1" max={session.messages} required
            />
            条
          </label>
          <button className="link" disabled={busy}>跳转</button>
        </form>
      </div>
      <ol className="reader-messages" tabIndex={0} aria-label="对话消息">
        {messages.map((m) => (
          <li key={m.index} className={m.role}>
            <div className="reader-line">
              <strong>{m.role === 'user' ? '用户' : '助手'}</strong>
              <small>第 {number(m.index + 1)} 条</small>
              {m.index === match && <span>命中</span>}
              {m.timestamp !== null && <small>{time(m.timestamp)}</small>}
            </div>
            <p dir="auto">{m.text}</p>
          </li>
        ))}
      </ol>
    </article>
  )
}
