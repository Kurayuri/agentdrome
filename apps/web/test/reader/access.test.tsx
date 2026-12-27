// @vitest-environment jsdom
import { act, cleanup, fireEvent, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { discover, type Action } from '../../src/contracts'
import { access, button, home, live, ok, reader, setup, snapshot, text } from './fixture'

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  localStorage.clear()
  sessionStorage.clear()
})

it('requires an independent local grant and does not auto-scan or cache conversation data', async () => {
  const { calls, user, unlock, launch } = setup()
  expect(calls).toEqual([])
  const field = screen.getByLabelText('临时访问码') as HTMLInputElement
  expect(field.type).toBe('password')
  fireEvent.change(field, { target: { value: 'invalid-access' } })
  await user.click(button('解锁阅读器'))
  expect(field.value).toBe('')
  expect(calls).toEqual([])
  await unlock()
  expect(calls).toHaveLength(1)
  expect(calls[0].body).toEqual({ action: 'status', access })
  expect(calls[0].url).toBe('/api/v1/library')
  expect(calls[0].init).toMatchObject({
    method: 'POST', mode: 'same-origin', cache: 'no-store', redirect: 'error', referrerPolicy: 'no-referrer',
  })
  expect(new Headers(calls[0].init.headers).get('Authorization')).toBe('Bearer console-test')
  await user.type(screen.getByLabelText('检索本机会话'), 'sensitive-query')
  await user.selectOptions(screen.getByLabelText('检索范围'), 'archived')
  await user.click(button('锁定并清空'))
  expect(calls).toHaveLength(1)
  expect(launch).not.toHaveBeenCalled()
  expect((screen.getByLabelText('临时访问码') as HTMLInputElement).value).toBe('')
  expect(document.body.innerHTML).not.toContain(access)
  for (const marker of [access, 'sensitive-query']) {
    expect(JSON.stringify(localStorage) + JSON.stringify(sessionStorage) + location.href).not.toContain(marker)
  }
})

it.each(['sessions.other', 'session_migration.prepare', 'session_migration.restore'])(
  'excludes %s, even when misdeclared, from discovery and ordinary invocation', async (id) => {
  const { calls, api } = setup()
  const declared = reader.manifest.capabilities[0]
  for (const visibility of ['public', 'local'] as const) {
    const capability = { ...declared, visibility, id }
    const custom = { ...reader, manifest: { ...reader.manifest, capabilities: [capability] } }
    expect(discover(snapshot(custom), true).actions).toEqual([])
    expect(discover(snapshot(custom), false).actions).toEqual([])
    const action: Action = { app: 'codex', instance: 'default', plugin: 'reader', capability }
    await expect(api.invoke(home.id, action, {})).rejects.toMatchObject({ code: 'forbidden' })
    await expect(api.read(home.id, action, {}, new AbortController().signal)).rejects.toMatchObject({ code: 'forbidden' })
  }
  expect(calls).toEqual([])
})

it.each([
  snapshot(), snapshot({ ...reader, enabled: false }), snapshot({ ...reader, builtin: false }),
  snapshot({ ...reader, manifest: { ...reader.manifest, permissions: [] } }),
  snapshot({ ...reader, manifest: { ...reader.manifest, permissions: ['session-content', 'other'] } }),
  snapshot({ ...reader, manifest: { ...reader.manifest, requires: ['other.plugin'] } }),
  snapshot({ ...reader, manifest: { ...reader.manifest, capabilities: reader.manifest.capabilities.slice(1) } }),
  snapshot(reader, true),
])('clears the active reader on node or plugin changes and skips unsupported lookups %#', async (next) => {
  const { open, rerender, calls } = setup()
  await open()
  const before = calls.length
  expect(document.body.textContent).toContain(text)
  rerender(next)
  expect(document.body.textContent).not.toContain(text)
  expect(screen.queryByLabelText('临时访问码')).toBeNull()
  rerender(snapshot(reader))
  expect((screen.getByLabelText('临时访问码') as HTMLInputElement).value).toBe('')
  expect(calls.length).toBe(before)
  expect(calls.at(-1)?.init.signal?.aborted).toBe(true)
})

it('leaves a remote node without contacting the reader on either node', async () => {
  const { calls, switchTo, user } = setup(snapshot(reader, true))
  await user.click(button('返回本机'))
  expect(switchTo).toHaveBeenCalledWith(home)
  expect(calls).toEqual([])
})

it('clears both content and grant on pagehide before browser history restoration', async () => {
  const { open } = setup()
  await open()
  expect(document.body.textContent).toContain(text)
  fireEvent(window, new Event('pagehide'))
  expect(screen.queryByRole('article')).toBeNull()
  expect(document.body.textContent).not.toContain(text)
  expect(document.body.textContent).not.toContain(live.title)
  expect((screen.getByLabelText('临时访问码') as HTMLInputElement).value).toBe('')
})

it.each([401, 403])('handles HTTP %i on a read without exposing the error or keeping stale content', async (code) => {
  const { user, open, respond, expire } = setup()
  await open()
  respond(() => new Response('private-error', { status: code }))
  await user.click(button('清理预览'))
  await screen.findByText(/已清空本页会话/)
  expect(document.body.textContent).not.toContain('private-error')
  expect(document.body.textContent).not.toContain(text)
  expect(expire).toHaveBeenCalledTimes(code === 401 ? 1 : 0)
})

it('checks only grant status on focus and clears active text on revocation', async () => {
  const { open, calls, status } = setup()
  await open()
  status(ok({ enabled: false }))
  fireEvent(window, new Event('focus'))
  await screen.findByText(/已清空本页会话/)
  expect(calls.at(-1)?.body).toEqual({ action: 'status', access })
  expect(document.body.textContent).not.toContain(text)
})

it('expires the page at its original deadline while polling only the grant', async () => {
  vi.useFakeTimers()
  const { until, calls, status } = setup()
  status({ ...ok({ enabled: true }), expires_at: until - 890 })
  const field = screen.getByLabelText('临时访问码')
  await act(async () => {
    fireEvent.change(field, { target: { value: access } })
    fireEvent.submit(field.closest('form')!)
  })
  expect(button('锁定并清空')).toBeTruthy()
  await act(async () => vi.advanceTimersByTimeAsync(5100).then(() => {}))
  expect(calls.map((call) => call.body.action)).toEqual(['status', 'status'])
  await act(async () => vi.advanceTimersByTimeAsync(5100).then(() => {}))
  expect(screen.getByText(/已清空本页会话/)).toBeTruthy()
})
