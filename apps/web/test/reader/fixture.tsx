import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { vi } from 'vitest'
import { apiClient } from '../../src/api'
import { discover, type Capability, type Plugin, type Snapshot } from '../../src/contracts'
import { Workspace } from '../../src/dashboard'
import Reader from '../../src/reader/Reader'
import type { LibraryCommand, Match, Receipt } from '../../src/reader/protocol'

export const access = 'a'.repeat(64)
export const at = 1718000000
export const text = '合成对话\n    <img src="https://invalid.example/pixel">\n<script>notCode()</script>\n[link](https://invalid.example/)'
export const home = { id: 'home', name: 'Studio', role: 'hub', last_seen: at, online: true } as const
export const peer = { ...home, id: 'peer', role: 'node' } as const
export const live: Match = {
  id: 'n-' + '1'.repeat(64), revision: 'b'.repeat(64), session_id: 'synthetic', parent_id: 'parent',
  origin: 'live', native_archived: false, partial: false, hidden: false, archived: false,
  title: '合成会话', snippet: '<b>literal</b>', match_index: null, messages: 2, bytes: 987, updated_at: at,
}
export const imported: Match = {
  ...live, id: 'i-' + '3'.repeat(64), origin: 'imported', title: '导入示例',
}
export const messages = [
  { index: 0, timestamp: at, role: 'user', text },
  { index: 1, timestamp: null, role: 'assistant', text: '此处是助手回复。' },
]
export const documentBundle = {
  bundle: {
    format: 'agentdrome.reader', version: 1, sha256: imported.id.slice(2),
    session: {
      session_id: live.session_id, parent_id: live.parent_id, updated_at: at,
      messages: messages.map(({ timestamp, role, text }) => ({ timestamp, role, text })),
    },
  },
}
export const plan: Receipt = {
  id: live.id, revision: 'c'.repeat(64), action: 'archive', archived: true,
  changed: true, hidden: false, native_modified: false,
}

const names = ['search', 'read', 'storage', 'export', 'import', 'archive', 'hide']
export const reader: Plugin = {
  enabled: true, builtin: true, status: 'ready',
  manifest: {
    id: 'reader', name: 'Reader', description: '', version: '1', protocol: 1,
    apps: ['codex'], instances: ['default'], requires: [], permissions: ['session-content'],
    capabilities: names.map((name): Capability => ({
      id: 'sessions.' + name, version: 1, title: name, description: '', resource: 'session-library',
      presentation: '', visibility: 'local', effect: ['import', 'archive', 'hide'].includes(name) ? 'write' : 'read',
      input_schema: {}, output_schema: {},
    })),
  },
}

export function snapshot(plugin?: Plugin, remote = false): Snapshot {
  return { node: remote ? peer : home, nodes: [home, peer], plugins: plugin ? [plugin] : [], bindings: [] }
}

export const ok = (result: unknown) => ({ status: 'ok', result })
export const preview = (receipt: Receipt) => ({ status: 'preview', operation_id: 'review-1', result: receipt })
export const searchResult = (item: Match = live) =>
  ok({ items: [item], total: 1, skipped: 0, next_offset: null, next_scan_offset: null })
export const readResult = (item: Match = live) => ok({ session: item, messages, next_offset: null })

type Body = LibraryCommand & { access: string }
type Answer = (body: Body) => unknown
export const button = (name: string) => screen.getByRole('button', { name })

export function setup(initial = snapshot(reader)) {
  const calls: { url: string; init: RequestInit; body: Body }[] = []
  const user = userEvent.setup()
  const expire = vi.fn()
  const launch = vi.fn()
  const switchTo = vi.fn()
  const api = apiClient('console-test', expire)
  const until = Math.floor(Date.now() / 1000) + 900
  let grant: unknown = ok({ enabled: true })
  let answer: Answer = () => { throw new Error('Unexpected action') }
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push({ url, init, body })
    const reply = body.action === 'status' ? grant : await answer(body)
    if (reply instanceof Response) return reply
    return Response.json({ expires_at: until, ...(reply as object) })
  })
  const tree = (snapshot: Snapshot) => (
    <Workspace.Provider value={{
      api, local: home, nodes: snapshot.nodes, snapshot, ...discover(snapshot, home.id === snapshot.node.id),
      launch, switchTo,
    }}>
      <Reader />
    </Workspace.Provider>
  )
  const ui = render(tree(initial))
  async function unlock() {
    fireEvent.change(screen.getByLabelText('临时访问码'), { target: { value: access } })
    await user.click(button('解锁阅读器'))
    await screen.findByText('锁定并清空')
  }
  async function open(item = live) {
    await unlock()
    if (item.hidden) await user.selectOptions(screen.getByLabelText('检索范围'), 'hidden')
    answer = (body) => body.action === 'invoke' && body.capability === 'sessions.search'
      ? searchResult(item) : readResult(item)
    await user.click(button('检索'))
    await user.click(await screen.findByText(item.title))
    await screen.findByRole('article', { name: '会话正文' })
  }
  return {
    calls, launch, expire, switchTo, user, until, unlock, open, api, unmount: ui.unmount,
    commands: () => calls.filter((c) => c.body.action !== 'status').map((c) => c.body),
    rerender: (snapshot: Snapshot) => ui.rerender(tree(snapshot)),
    respond: (handler: Answer) => { answer = handler },
    status: (reply: unknown) => { grant = reply },
  }
}
