// @vitest-environment jsdom
import { createElement as h, useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { Workspace } from '../../src/dashboard'
import { ControlContext } from '../../src/management/control'
import { Pairing } from '../../src/management/pairing/Pairing'
import { ScopeEditor } from '../../src/management/pairing/Scopes'
import { active, currentScopes, delegation, pairing, sameScopes } from '../../src/management/pairing/model'

const local = { role: 'node', id: 'node', name: 'Node', fingerprint: '1'.repeat(64) }
const center = { role: 'hub', id: 'hub', name: 'Hub', fingerprint: '2'.repeat(64) }
const state = { identity: local, endpoint: null, invitations: [], peers: [] }
const grant = { revision: 1, destination: null, scopes: [] }
const view = { hub: null, grant, active: false, permissions: ['instances.manage', 'collection.read'] }
const blank = { online: true, last_seen: 0 }
const actions = [
  { permission: 'instances.manage', title: '启动实例', scoped: true, local_only: false },
  { permission: 'refresh.read', title: '核对采集来源', app_scoped: true, local_only: false },
  { permission: 'collection.read', title: '查看采集计划', scoped: false, local_only: false },
  { permission: 'identity.manage', title: '本机密钥', local_only: true },
]

afterEach(cleanup)

function setup({ node = local, data = state, permissions = view, remote = false, children = h(Pairing) } = {}) {
  const query = vi.fn(async id => id === 'pairing.view' ? data : permissions)
  const preview = vi.fn()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const control = { node, local: remote ? center : node, query, preview, actions, allowed: () => true }
  const workspace = { actions: [{ app: 'codex' }, { app: 'agy' }] }
  render(h(QueryClientProvider, { client },
    h(Workspace.Provider, { value: workspace }, h(ControlContext.Provider, { value: control }, children))))
  return { user: userEvent.setup(), query, preview }
}

it('validates identities, expiry and grant destinations before presenting controls', () => {
  expect(pairing(state, 'another')).toBe(false)
  expect(pairing({ ...state, peers: [{ ...center, ...blank, fingerprint: '' }] }, local.id)).toBe(false)
  expect(active({ state: 'issued', expires_at: 10 }, 9)).toBe(true)
  expect(active({ state: 'pending', expires_at: 10 }, 10)).toBe(false)
  expect(active({ state: 'cancelled', expires_at: 10 }, 1)).toBe(false)
  const delegated = {
    active: true, hub: 'hub:current', permissions: view.permissions,
    grant: { revision: 1, destination: 'hub:old', scopes: ['collection.read'] },
  }
  expect(delegation(delegated)).toBe(true)
  expect(currentScopes(delegated)).toEqual([])
  expect(currentScopes({ ...delegated, hub: 'hub:old' })).toEqual(['collection.read'])
  expect(sameScopes(['a', 'b'], ['b', 'a'])).toBe(true)
  expect(delegation({ ...view, grant: { ...grant, scopes: ['refresh.read:codex'] } })).toBe(true)
  for (const malformed of [['a:b:c:d'], ['a:'], ['a:b:'], ['a', 'a'], ['a:../b:x']]) {
    expect(delegation({ ...view, grant: { ...grant, scopes: malformed } })).toBe(false)
  }
})

it('never exposes enrollment remotely and does not perform reads for a remote view', () => {
  const { query, preview } = setup({ remote: true })
  expect(screen.getByText(/仅限目标设备/)).toBeTruthy()
  expect(query).not.toHaveBeenCalled()
  expect(preview).not.toHaveBeenCalled()
})

it('keeps an existing unprivileged pairing independent until the node explicitly delegates', async () => {
  const { user, preview } = setup({
    data: { ...state, peers: [{ ...center, ...blank }] },
    permissions: { ...view, hub: center.id + ':' + center.fingerprint },
  })
  await screen.findByText('未授予管理权限')
  const read = screen.getByRole('checkbox', { name: /查看采集计划/ })
  expect(read.checked).toBe(false)
  expect(preview).not.toHaveBeenCalled()
  await user.click(read)
  await user.click(screen.getByText('预览委托变更'))
  expect(preview).toHaveBeenCalledExactlyOnceWith('delegation.set', { revision: 1, scopes: ['collection.read'] })
})

it('includes only explicitly added scopes in a join preview and never broadens a limited scope', async () => {
  const { user, preview } = setup()
  const code = await screen.findByLabelText('中心邀请码')
  await user.type(code, 'synthetic-code')
  await user.click(screen.getByText('按应用和实例授权'))
  await user.type(screen.getByLabelText('应用 ID'), 'codex')
  const add = screen.getByText('添加范围')
  await user.click(add)
  expect(screen.getByRole('checkbox', { name: /启动实例/ }).disabled).toBe(true)
  expect(add.disabled).toBe(true)
  await user.click(screen.getByText('核对中心身份'))
  expect(preview).toHaveBeenCalledWith('pairing.join', {
    code: 'synthetic-code', scopes: ['instances.manage:codex:default'],
  }, expect.any(Function))
  await user.click(screen.getByRole('button', { name: '移除范围 instances.manage:codex:default' }))
  expect(screen.getByRole('checkbox', { name: /启动实例/ }).disabled).toBe(false)
})

it('never derives a grant for a host-only action from a permission name', async () => {
  function Editor() {
    const [allowed, setAllowed] = useState([])
    return h(ScopeEditor, { permissions: ['identity.manage', 'collection.read'], scopes: allowed, update: setAllowed })
  }
  setup({ children: h(Editor) })
  expect(screen.queryByText('本机密钥')).toBeNull()
  expect(screen.getAllByRole('checkbox')).toHaveLength(1)
})

it('does not reconstitute invitation secrets or approvals from inactive history', async () => {
  const old = { id: 'prior', state: 'pending', expires_at: 1, scopes: [], peer: local }
  const { preview } = setup({ node: center, data: { ...state, identity: center, invitations: [old] } })
  await waitFor(() => expect(screen.getByText('已过期')).toBeTruthy())
  expect(screen.queryByText('核准配对')).toBeNull()
  expect(screen.queryByLabelText('一次性邀请码')).toBeNull()
  expect(preview).not.toHaveBeenCalled()
})

it('requires explicit whole-application consent and lets an administrator clear obsolete instance grants', async () => {
  function Editor() {
    const [allowed, setAllowed] = useState(['refresh.read:codex:default'])
    return h(ScopeEditor, { permissions: ['refresh.read'], scopes: allowed, update: setAllowed })
  }
  const { user } = setup({ children: h(Editor) })
  const all = screen.getByRole('checkbox', { name: /核对采集来源/ })
  expect(all.checked).toBe(false)
  expect(all.disabled).toBe(true)
  await user.click(screen.getByRole('button', { name: '移除 refresh.read:codex:default' }))
  expect(all.disabled).toBe(false)
  await user.click(screen.getByText('按应用授权（全部实例）'))
  expect(screen.queryByLabelText('实例 ID')).toBeNull()
  await user.type(screen.getByLabelText('应用 ID'), 'codex')
  await user.click(screen.getByText('添加范围'))
  expect(all.checked).toBe(false)
  expect(all.disabled).toBe(true)
  expect(screen.getByRole('button', { name: '移除范围 refresh.read:codex' })).toBeTruthy()
})
