// @vitest-environment jsdom
import { act, cleanup, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { access, button, imported, live, messages, ok, readResult, searchResult, setup, text } from './fixture'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('follows result and scan cursors only on request, preserving the submitted scope on previous pages', async () => {
  const { user, unlock, commands, respond } = setup()
  await unlock()
  const archived = { ...live, archived: true }
  respond((body) => {
    if (body.action !== 'invoke' || body.capability !== 'sessions.search') throw new Error()
    if (body.input.scan_offset === 7) return searchResult(archived)
    const offset = Number(body.input.offset)
    return ok({
      items: [{ ...archived, title: '第 ' + (offset + 1) + ' 项' }],
      skipped: 2, total: 2, next_offset: offset === 0 ? 1 : null, next_scan_offset: 7,
    })
  })
  await user.type(screen.getByLabelText('检索本机会话'), '山谷')
  await user.selectOptions(screen.getByLabelText('检索范围'), 'archived')
  await user.click(button('检索'))
  await screen.findByText('第 1 项')
  expect(screen.getByText(/已跳过 2 项/)).toBeTruthy()
  await user.type(screen.getByLabelText('检索本机会话'), '修改')
  await user.click(button('下一页'))
  await screen.findByText('第 2 项')
  await user.click(button('检索下一批'))
  await screen.findByText(live.title)
  await user.click(button('上一页'))
  await screen.findByText('第 2 项')
  expect(commands()).toEqual([[0, 0], [0, 1], [7, 0], [0, 1]].map(([scan_offset, offset]) => ({
    action: 'invoke', access, capability: 'sessions.search',
    input: { query: '山谷', scope: 'archived', scan_offset, offset, limit: 12 },
  })))
})

it.each([
  ['all', { ...imported, hidden: true }],
  ['imported', live],
  ['active', { ...live, archived: true }],
  ['archived', live],
  ['hidden', imported],
] as const)('does not display results outside the requested %s scope', async (scope, unexpected) => {
  const { user, unlock, respond } = setup()
  await unlock()
  respond(() => searchResult(unexpected))
  await user.selectOptions(screen.getByLabelText('检索范围'), scope)
  await user.click(button('检索'))
  await screen.findByText(/本次检索未完成/)
  expect(document.body.textContent).not.toContain(unexpected.title)
  expect(document.body.textContent).not.toContain(unexpected.snippet)
})

it('can search the next batch after zero hits without auto-scanning older files', async () => {
  const { user, unlock, respond, commands } = setup()
  await unlock()
  respond(() => ok({ items: [], total: 0, next_offset: null, next_scan_offset: 2048, skipped: 0 }))
  await user.click(button('检索'))
  await screen.findByText('本批找到 0 条')
  expect(button('检索下一批')).toBeTruthy()
  expect(commands()).toHaveLength(1)
})

it('renders title, snippet and message as inert text and never puts them in storage or the URL', async () => {
  const { open } = setup()
  await open({ ...live, title: '<a href="https://invalid.example/">Title</a>' })
  const view = screen.getByRole('article')
  expect(view.querySelector('p')?.textContent).toBe(text)
  expect(screen.getByText(live.snippet)).toBeTruthy()
  expect(document.querySelectorAll('img, script, a, iframe, object, video, audio')).toHaveLength(0)
  expect(JSON.stringify(localStorage) + JSON.stringify(sessionStorage) + location.href).not.toContain('合成对话')
  expect(screen.queryByText('隐藏副本')).toBeNull()
})

it('pins the selected revision, opens on a match and pages through variable-length message slices', async () => {
  const { unlock, user, respond, commands } = setup()
  const session = { ...live, messages: 9, match_index: 5 }
  await unlock()
  respond((body) => {
    if (body.action !== 'invoke') throw new Error()
    if (body.capability === 'sessions.search') return searchResult(session)
    const index = Number(body.input.offset)
    return ok({
      session, messages: [{ ...messages[0], index, text: '合成消息 ' + index }],
      next_offset: index === 8 ? null : index + 1,
    })
  })
  await user.click(button('检索'))
  await user.click(await screen.findByText(session.title))
  await screen.findByText('合成消息 5')
  const conversation = () => within(screen.getByRole('article'))
  expect(conversation().getByText('命中')).toBeTruthy()
  await user.click(button('下一页消息'))
  await screen.findByText('合成消息 6')
  await user.click(button('上一页消息'))
  await screen.findByText('合成消息 5')
  await user.click(button('从头阅读'))
  await screen.findByText('合成消息 0')
  await user.type(screen.getByLabelText('消息序号'), '9')
  await user.click(button('跳转'))
  await screen.findByText('合成消息 8')
  await user.click(button('定位命中'))
  await screen.findByText('合成消息 5')
  await user.click(button('返回结果'))
  expect(screen.queryByRole('article')).toBeNull()
  expect(commands().slice(1)).toEqual([5, 6, 5, 0, 8, 5].map((offset) => ({
    action: 'invoke', capability: 'sessions.read', access,
    input: { id: session.id, revision: session.revision, offset, limit: 20 },
  })))
})

it.each([
  { ...live, id: 'n-' + '2'.repeat(64) },
  { ...live, revision: 'e'.repeat(64) },
  { ...live, session_id: 'other' },
])('rejects a changed session response %#', async (changed) => {
  const { user, unlock, respond } = setup()
  await unlock()
  respond(() => searchResult())
  await user.click(button('检索'))
  respond(() => readResult(changed))
  await user.click(await screen.findByText(live.title))
  await screen.findByText(/会话可能已变化或不可读/)
  expect(document.body.textContent).not.toContain(text)
})

it('discards delayed replies from a locked reader after starting a new authorization', async () => {
  const { user, unlock, respond } = setup()
  await unlock()
  let finish!: () => void
  respond(() => new Promise((done) => { finish = () => done(searchResult()) }))
  await user.click(button('检索'))
  await user.click(button('锁定并清空'))
  await unlock()
  await act(async () => finish())
  expect(screen.queryByText(live.title)).toBeNull()
})
