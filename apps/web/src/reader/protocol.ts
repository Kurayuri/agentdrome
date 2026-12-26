import type { Fields, Reply, Snapshot } from '../contracts'

const capabilities = {
  'sessions.search': 'read',
  'sessions.read': 'read',
  'sessions.export': 'read',
  'sessions.storage': 'read',
  'sessions.import': 'write',
  'sessions.archive': 'write',
  'sessions.hide': 'write',
} as const

export type LibraryCommand =
  | { action: 'status' }
  | { action: 'invoke'; capability: keyof typeof capabilities; input: Fields }
  | { action: 'confirm'; operation_id: string }
export type LibraryReply = Reply & { expires_at: number }
export type Send = (command: Exclude<LibraryCommand, { action: 'status' }>) => Promise<LibraryReply>

// The ordinary capability resolver deliberately excludes session content.
// The host checks the selected builtin again on every library request.
export function readerVersion(snapshot: Snapshot) {
  const reader = snapshot.plugins.find((p) => p.manifest.id === 'reader')
  if (!reader?.builtin || !reader.enabled || reader.status !== 'ready') return
  const m = reader.manifest
  if (
    m.protocol !== 1 ||
    !m.apps.includes('codex') ||
    !m.instances.includes('default') ||
    m.permissions.length !== 1 || m.permissions[0] !== 'session-content' || m.requires.length !== 0 ||
    !Object.entries(capabilities).every(([name, effect]) =>
      m.capabilities.some((c) =>
        c.id === name && c.version === 1 && c.visibility === 'local' && c.effect === effect,
      ),
    )
  )
    return
  return m.version
}

export const searchLimit = 12
export const pageLimit = 20
export const scopes = {
  all: '全部可见',
  active: '未归档',
  archived: '已归档',
  imported: '导入副本',
  hidden: '已隐藏',
}
export type Scope = keyof typeof scopes
export type Cursor = { offset: number; scan_offset: number }
export type Search = Cursor & { query: string; scope: Scope }

export type Summary = {
  id: string
  revision: string
  session_id: string
  parent_id: string | null
  origin: 'live' | 'imported'
  native_archived: boolean
  archived: boolean
  hidden: boolean
  partial: boolean
  title: string
  messages: number
  bytes: number
  updated_at: number
}
export type Match = Summary & { snippet: string; match_index: number | null }
export type Results = {
  items: Match[]
  total: number
  skipped: number
  next_offset: number | null
  next_scan_offset: number | null
}
export type Message = { role: 'user' | 'assistant'; text: string; timestamp: number | null }
export type Page = {
  session: Summary
  messages: (Message & { index: number })[]
  next_offset: number | null
}
export type Counts = { files: number; bytes: number }
export type Storage = {
  live: Counts
  imported: Counts
  candidates: Counts
  skipped: number
  preview_only: true
}
export type Receipt = {
  action: 'import' | 'archive' | 'hide'
  id: string
  revision: string
  changed: boolean
  archived: boolean
  hidden: boolean
  native_modified: false
}
export type Proposal = { receipt: Receipt; operation: string }
