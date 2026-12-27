// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Control } from '../../src/management/control'
import { Accounts } from '../../src/management/catalog/Accounts'
import { Pricing } from '../../src/management/pricing/Pricing'

const identity = vi.hoisted(() => ({ verified: true }))
vi.mock('../../src/identity/Identity', () => ({ useIdentity: () => identity }))
afterEach(cleanup)

function open(View = Pricing) {
  identity.verified = true
  const client = new QueryClient()
  let complete: ((result: Fields) => void) | undefined
  const node: Host = { id: 'test', name: 'Test node', role: 'node', online: true, last_seen: 0 }
  const control: Control = {
    node, local: node, epoch: 0,
    actions: ['accounts.list', 'catalog.upload', 'catalog.uploads', 'catalog.import'].map(id => ({
      id, title: id, permission: id, version: 1, minimum_host: '1', risk: 'privileged',
      scoped: true, app_scoped: true, local_only: false, allowed: true, cancel: 'preview',
    })),
    allowed: id => ['pricing.view', 'pricing.upload', 'pricing.files', 'pricing.reprice'].includes(id),
    request: async () => { throw new Error('No direct requests expected') },
    query: async <T,>(id: string) => (id === 'accounts.list' ? { accounts: [] } :
      id === 'pricing.files' || id === 'catalog.uploads' ?
      { files: [{ id: 'sample', sha256: 'private-digest', complete: true, offset: 1, size: 1, expires_at: 123 }] } :
      { active: { id: 'litellm', generation: 1, sha256: null }, directories: [] }) as T,
    preview: async (_id, _input, done) => { complete = done },
    refresh() {},
  }
  const view = () => <QueryClientProvider client={client}>
    <ControlContext.Provider value={control}><View /></ControlContext.Provider>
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

it('retains a newly confirmed account migration count without retaining the previous source or file', async () => {
  const { verify, confirm } = open(Accounts)
  click('迁入目录')
  await screen.findByText('private-digest')
  fireEvent.change(screen.getByLabelText('快照来源'), { target: { value: 'cc-switch' } })
  click('预演快照导入')
  verify(false)
  expect(screen.queryByText('private-digest')).toBeNull()
  expect(screen.queryByLabelText('独立目录快照')).toBeNull()
  verify(true)
  expect((await screen.findByLabelText('快照来源') as HTMLSelectElement).value).toBe('auth-hub')
  confirm({ inserted: 2, duplicates: 1, skipped: 0, verified: 3, detail: 'private-detail' })
  expect(screen.getByText('新增 2 项 · 重复 1 项 · 跳过 0 项 · 已核实 3 项')).toBeTruthy()
  expect(screen.queryByText(/private-detail/)).toBeNull()
  click('账号目录')
  click('迁入目录')
  expect(screen.queryByText(/新增 2 项/)).toBeNull()
})
