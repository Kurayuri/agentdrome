// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import type { Action, Fields, Host, Request } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { management } from '../src/pluginManagement'

const local: Host = { id: 'local', name: 'Local', role: 'hub', online: true, last_seen: 10 }
const peer: Host = { ...local, id: 'peer', name: 'Peer', role: 'node' }
const save: Action = {
  app: '', instance: 'default', plugin: 'rates',
  capability: {
    id: 'pricing.save', version: 1, title: '调整费率', description: '', effect: 'write',
    visibility: 'local', resource: 'rates', presentation: '',
    input_schema: { type: 'object', properties: { model: { type: 'string' } } },
    output_schema: { type: 'object' },
  },
}
const preview = () => Response.json({ status: 'preview', operation_id: 'once', result: { after: 'review' } })
const success = () => Response.json({ status: 'ok', result: { status: 'ok' } })

function open(request: Request = { action: save }, node = local, pin = true) {
  const user = userEvent.setup()
  const calls: Fields[] = []
  const fetch = vi.fn(async (_: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    return body.operation_id ? success() : preview()
  })
  vi.stubGlobal('fetch', fetch)
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const api = apiClient('synthetic', vi.fn())
  const initial = request.action.plugin ? [request.action] : []
  const view = (actions: Action[], target: Host, show = true) => (
    <QueryClientProvider client={client}>
      <Workspace.Provider value={{
        local, nodes: [local, peer], actions, api,
        snapshot: { node: target, plugins: [], bindings: [], nodes: [], supports_expected_plugin: pin || undefined },
        conflicts: [], alternatives: [], switchTo: vi.fn(), launch: vi.fn(),
      }}>
        {show && <ActionDialog request={request} onClose={() => rerender(view(actions, target, false))} />}
      </Workspace.Provider>
    </QueryClientProvider>
  )
  const { rerender } = render(view(initial, node))
  return { calls, fetch, user, refresh: (actions = initial, target = node) => rerender(view(actions, target)) }
}

const button = (name: string) => screen.getByRole('button', { name })

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it.each(['replaced', 'disabled', 'schema', 'effect', 'target'])(
  'discards stale input on %s, even if another snapshot restores the old binding', async (change) => {
    const { user, calls, refresh } = open()
    await user.type(screen.getByRole('textbox'), 'original draft')
    const updated = structuredClone(save)
    if (change === 'replaced') updated.plugin = 'other'
    if (change === 'schema') updated.capability.input_schema.required = ['model']
    if (change === 'effect') updated.capability.effect = 'read'
    refresh(change === 'disabled' ? [] : [updated], change === 'target' ? peer : local)
    expect(screen.queryByRole('textbox')).toBeNull()
    refresh()
    expect(screen.queryByRole('button', { name: '预览操作' })).toBeNull()
    expect(calls).toEqual([])
    await user.click(button('关闭'))
    refresh()
    expect((screen.getByRole('textbox') as HTMLInputElement).value).toBe('')
  },
)

it('checks the selected plugin before preview and stops a stale confirmation', async () => {
  const { user, calls, refresh } = open()
  await user.type(screen.getByRole('textbox'), 'sample')
  refresh([structuredClone(save)], { ...local, last_seen: 99 })
  await user.click(button('预览操作'))
  await screen.findByText('确认执行')
  expect(calls).toEqual([{ node: 'local', capability: 'pricing.save', expected_plugin: 'rates',
    instance: 'default', input: { model: 'sample' } }])
  refresh([{ ...save, plugin: 'replacement' }])
  expect(screen.queryByRole('button', { name: '确认执行' })).toBeNull()
  expect(calls).toHaveLength(1)
})

it('preserves draft input when a snapshot changes only the property order', async () => {
  const action = structuredClone(save)
  action.capability.input_schema.properties!.rate = { type: 'number' }
  const { user, refresh } = open({ action })
  await user.type(screen.getByRole('textbox'), 'draft')
  const fresh = structuredClone(action)
  const fields = fresh.capability.input_schema.properties!
  fresh.capability.input_schema.properties = { rate: fields.rate, model: fields.model }
  refresh([fresh])
  expect((screen.getByRole('textbox') as HTMLInputElement).value).toBe('draft')
})

it('never restores confirmation after a late preview for a retired binding', async () => {
  const { user, fetch, refresh } = open()
  let finish!: (reply: Response) => void
  fetch.mockReturnValueOnce(new Promise((resolve) => { finish = resolve }))
  await user.click(button('预览操作'))
  refresh([{ ...save, plugin: 'replacement' }])
  refresh()
  finish(preview())
  await waitFor(() => expect((button('关闭') as HTMLButtonElement).disabled).toBe(false))
  expect(screen.queryByRole('button', { name: '确认执行' })).toBeNull()
  expect(fetch).toHaveBeenCalledTimes(1)
})

it.each(['old', 'remote', 'host', 'local'])('keeps %s preview and confirmation envelopes distinct', async (kind) => {
  const action: Action = { ...save, capability: {
    ...save.capability, id: 'sample.refresh', effect: 'refresh', visibility: 'public',
  } }
  const request = kind === 'host' ? management('disable', '停用示例', { id: 'sample' }) : { action }
  const target = kind === 'remote' ? peer : local
  const { user, calls, refresh } = open(request, target, kind !== 'old')
  await user.click(button('预览操作'))
  await user.click(await screen.findByText('确认执行'))
  await screen.findByText('操作已完成')
  refresh([])
  expect(screen.getByText('操作已完成')).toBeTruthy()
  if (kind === 'local') expect(calls[0].expected_plugin).toBe(action.plugin)
  else expect(calls[0]).not.toHaveProperty('expected_plugin')
  expect(calls[1]).toEqual({ node: target.id, operation_id: 'once' })
})

it('allows preview corrections, locks an in-flight confirm and never resubmits a lost receipt', async () => {
  const { user, fetch, refresh } = open()
  fetch.mockResolvedValueOnce(Response.json({ error: { code: 'invalid', message: '请修正模型' } }, { status: 400 }))
  await user.type(screen.getByRole('textbox'), 'demo')
  await user.click(button('预览操作'))
  await screen.findByText('请修正模型')
  await user.type(screen.getByRole('textbox'), '-2')
  await user.click(button('预览操作'))
  const confirm = await screen.findByText('确认执行')
  let reject!: (e: Error) => void
  fetch.mockReturnValueOnce(new Promise((_, fail) => { reject = fail }))
  const form = confirm.closest('form')!
  fireEvent.submit(form)
  fireEvent.submit(form)
  expect(fetch).toHaveBeenCalledTimes(3)
  reject(new Error('lost'))
  await screen.findByText(/不会自动重试/)
  fireEvent.submit(form)
  expect(fetch).toHaveBeenCalledTimes(3)
  await user.click(button('关闭窗口'))
  refresh()
  expect(button('预览操作')).toBeTruthy()
  expect(screen.queryByText(/不会自动重试/)).toBeNull()
})
