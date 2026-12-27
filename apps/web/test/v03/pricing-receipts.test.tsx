// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Control } from '../../src/management/control'
import { Pricing } from '../../src/management/pricing/Pricing'

const identity = vi.hoisted(() => ({ verified: true }))
vi.mock('../../src/identity/Identity', () => ({ useIdentity: () => identity }))
afterEach(cleanup)

function open() {
  identity.verified = true
  const client = new QueryClient()
  let complete: ((result: Fields) => void) | undefined
  const node: Host = { id: 'test', name: 'Test node', role: 'node', online: true, last_seen: 0 }
  const control: Control = {
    node, local: node, actions: [], epoch: 0,
    allowed: id => ['pricing.view', 'pricing.upload', 'pricing.files', 'pricing.reprice'].includes(id),
    request: async () => { throw new Error('No direct requests expected') },
    query: async <T,>(id: string) => (id === 'pricing.files' ?
      { files: [{ id: 'sample', sha256: 'private-digest', complete: true, offset: 1, size: 1, expires_at: 123 }] } :
      { active: { id: 'litellm', generation: 1, sha256: null }, directories: [] }) as T,
    preview: async (_id, _input, done) => { complete = done },
    refresh() {},
  }
  const view = () => <QueryClientProvider client={client}>
    <ControlContext.Provider value={control}><Pricing /></ControlContext.Provider>
  </QueryClientProvider>
  const { rerender } = render(view())
  return {
    verify(verified: boolean) { identity.verified = verified; rerender(view()) },
    confirm(result: Fields) {
      expect(complete).toBeDefined()
      act(() => complete!(result))
      complete = undefined
    },
  }
}

const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }))

it('shows only the fresh repricing summary if verification expired during review', async () => {
  const { verify, confirm } = open()
  click('历史重计价')
  const model = await screen.findByLabelText('历史模型')
  fireEvent.change(model, { target: { value: 'private-filter' } })
  click('预演历史重计价')
  verify(false)
  expect(screen.queryByLabelText('历史模型')).toBeNull()
  verify(true)
  expect((await screen.findByLabelText('历史模型') as HTMLInputElement).value).toBe('')
  confirm({ scanned: 2, repriced: 1, estimated_usd: '3', unknown: 0, next_offset: 2 })
  expect(screen.getByText(/本页扫描 2 条 · 补齐 1 条/)).toBeTruthy()
  expect(screen.queryByText('转到下一页')).toBeNull()
  verify(false)
  verify(true)
  expect(screen.queryByText(/本页扫描/)).toBeNull()
})

it('drops the old file choice and receives an import summary after verification', async () => {
  const { verify, confirm } = open()
  click('导入旧账本')
  fireEvent.click(await screen.findByLabelText('合并已核实账本'))
  click('预演合并账本')
  verify(false)
  expect(screen.queryByText('private-digest')).toBeNull()
  verify(true)
  expect((await screen.findByLabelText('合并已核实账本') as HTMLInputElement).checked).toBe(false)
  confirm({ inserted: 3, updated: 0, duplicates: 1, conflicts: 0, verified: 4 })
  expect(screen.getByText(/新增 3 · 更新 0 · 重复 1/)).toBeTruthy()
  click('历史重计价')
  expect(screen.queryByText(/新增 3/)).toBeNull()
})
