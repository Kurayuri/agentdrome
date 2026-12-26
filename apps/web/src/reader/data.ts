import { record } from '../contracts'
import {
  pageLimit, searchLimit, type Match, type Message, type Page, type Receipt,
  type Results, type Search, type Storage, type Summary,
} from './protocol'

export function ensure(ok: unknown): asserts ok {
  if (!ok) throw new TypeError('会话数据与本次请求不匹配。')
}

const count = (n: unknown, max = Number.MAX_SAFE_INTEGER): n is number =>
  typeof n === 'number' && Number.isSafeInteger(n) && n >= 0 && n <= max
const date = (v: unknown) => count(v, 253_402_300_799)
export const digest = (v: unknown): v is string => typeof v === 'string' && /^[a-f0-9]{64}$/.test(v)
export const sessionId = (v: unknown): v is string =>
  typeof v === 'string' && /^[a-z0-9][a-z0-9_.-]{0,95}$/i.test(v) && !v.includes('..') && !v.startsWith('sk-')
const entryId = (v: unknown): v is string => typeof v === 'string' && /^[ni]-[a-f0-9]{64}$/.test(v)
const printable = (v: unknown): v is string =>
  typeof v === 'string' && !/[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(v)

function summary(row: unknown): row is Summary {
  return record(row) && entryId(row.id) && digest(row.revision) && sessionId(row.session_id) &&
    (row.parent_id === null || (sessionId(row.parent_id) && row.parent_id !== row.session_id)) &&
    row.origin === (row.id.startsWith('i-') ? 'imported' : 'live') &&
    typeof row.native_archived === 'boolean' && typeof row.archived === 'boolean' &&
    typeof row.hidden === 'boolean' && (!row.hidden || row.origin === 'imported') &&
    typeof row.partial === 'boolean' && date(row.updated_at) && count(row.bytes) &&
    count(row.messages, 100_000) && row.messages > 0 && printable(row.title) && row.title.length <= 192
}

function match(row: unknown): row is Match {
  if (!record(row) || !printable(row.snippet) || row.snippet.length > 384) return false
  const index = row.match_index
  return summary(row) && (index === null || count(index, row.messages - 1))
}

function included(item: Match, scope: Search['scope']) {
  if (item.hidden) return scope === 'hidden'
  switch (scope) {
    case 'all': return true
    case 'active': return !item.archived
    case 'archived': return item.archived
    case 'imported': return item.origin === 'imported'
    case 'hidden': return false
  }
}

export function results(data: unknown, search: Search): Results {
  ensure(record(data) && Array.isArray(data.items) && data.items.length <= searchLimit &&
    data.items.every(match) && count(data.total) && count(data.skipped))
  const next = search.offset + data.items.length
  const scan = data.next_scan_offset ?? null
  ensure(
    data.items.every((m) => included(m, search.scope)) &&
    new Set(data.items.map((m) => m.id)).size === data.items.length &&
    (data.items.length === 0 || next <= data.total) &&
    data.next_offset === (next < data.total ? next : null) &&
    (data.next_offset === null || next > search.offset) &&
    (scan === null || (count(scan, 100_000) && scan > search.scan_offset)),
  )
  return {
    items: data.items, total: data.total, skipped: data.skipped,
    next_offset: data.next_offset as number | null, next_scan_offset: scan,
  }
}

const encoder = new TextEncoder()

export function message(row: unknown): row is Message {
  return record(row) && (row.role === 'user' || row.role === 'assistant') &&
    (row.timestamp === null || date(row.timestamp)) && printable(row.text) &&
    row.text.trim() !== '' && encoder.encode(row.text).length <= 256 * 1024
}

export function page(data: unknown, selected: Summary, offset: number): Page {
  ensure(record(data) && summary(data.session) && Array.isArray(data.messages))
  const { session, messages } = data
  ensure(
    session.id === selected.id && session.revision === selected.revision &&
    session.session_id === selected.session_id && session.messages === selected.messages &&
    session.hidden === selected.hidden && session.archived === selected.archived &&
    messages.length > 0 && messages.length <= pageLimit &&
    messages.every((m, i) => record(m) && m.index === offset + i && message(m)),
  )
  const next = offset + messages.length
  ensure(next <= session.messages && data.next_offset === (next < session.messages ? next : null))
  return { session, messages, next_offset: next < session.messages ? next : null }
}

export function storage(data: unknown): Storage {
  const counts = (row: unknown) => {
    ensure(record(row) && count(row.files) && count(row.bytes))
    return { files: row.files, bytes: row.bytes }
  }
  ensure(record(data) && data.preview_only === true && count(data.skipped))
  const imported = counts(data.imported)
  const candidates = counts(data.candidates)
  ensure(candidates.files <= imported.files && candidates.bytes <= imported.bytes)
  return { live: counts(data.live), imported, candidates, skipped: data.skipped, preview_only: true }
}

export function receipt(data: unknown): Receipt {
  ensure(
    record(data) && entryId(data.id) && digest(data.revision) &&
    (data.action === 'archive' || data.action === 'import' || data.action === 'hide') &&
    typeof data.changed === 'boolean' && typeof data.archived === 'boolean' &&
    typeof data.hidden === 'boolean' && data.native_modified === false &&
    (data.id.startsWith('i-') || (data.action === 'archive' && !data.hidden)),
  )
  return {
    action: data.action, id: data.id, revision: data.revision,
    changed: data.changed, archived: data.archived, hidden: data.hidden, native_modified: false,
  }
}
