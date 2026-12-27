// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { Workspace, type Dashboard } from '../../src/dashboard'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { Review, type Draft } from '../../src/management/review'
import { Reapproval } from '../../src/management/providers/Reapproval'
import { checkReapproval, pendingReapproval } from '../../src/management/providers/reapproval-model'
import type { Status } from '../../src/proxy/routes'

// A valid passkey must not override a bad plan or revoked grant.
vi.mock('../../src/identity/Identity', () => ({ useIdentity: () => ({ verified: true, busy: false }) }))
afterEach(cleanup)
const node: Host = { id: 'target', name: '甲', role: 'node', online: true, last_seen: 0 }
const app = 'codex'
const old = '0.2.1'
const version = '0.3.0'
const id = (n: number) => '11111111-aaaa-aaaa-aaaa-00000000000' + n
const generation = id(1)
const pin = { stage: 'request' as const, id: 'filter-store', digest: 'a'.repeat(64), version: old,
  timeout_ms: 2000 as const, on_error: 'stop' as const }
const member = (n: number, next: boolean) => ({
  app, provider_id: id(n), name: '测试供应商 ' + n, account_id: id(n + 4), account_revision: 3,
  provider_revision: 4, model: 'example', base_url: 'http://127.0.0.1:1/v1', protocol: 'responses',
  adapter: { id: 'gateway', version: next ? version : old, digest: null as string | null },
  filters: [{ ...pin }], ...(next ? {} : { generation }),
})
function route(next: boolean) {
  return { ...member(2, next), routing: {
    weight: 7, alternatives: [{ route: member(3, next), weight: 2 }, { route: member(4, next), weight: 1 }],
    selector: { id: 'routing-fixed', version: next ? version : old, digest: null as string | null }, allow_retry: false,
  } }
}
const plan = () => ({ app, before: route(false), after: route(true), impact: '正文风险', recovery: '可停用' })
const status: Status = { app, route: route(false), ready: false, enabled: true, message: '' }
const action: Action = { id: 'providers.reapprove', permission: 'providers.configure', title: '核准',
  risk: 'privileged', version: 1, minimum_host: version, cancel: 'preview', scoped: false,
  allowed: true, local_only: false, app_scoped: true }
const grants = ['providers.read:codex', 'providers.configure:codex', 'plugins.content:codex']
function mount(summary?: Fields, scopes = grants, target = node.id) {
  const control = { node, preview: vi.fn(), request: vi.fn(), scopes, actions: [
    action, { ...action, id: 'providers.status', risk: 'read', permission: 'providers.read' },
    { ...action, id: 'plugins.content', permission: 'plugins.content' },
  ] } as unknown as Control
  const dashboard = { snapshot: { host_version: version, node: { ...node, id: target } } } as Dashboard
  const draft: Draft = { action, ticket: 'synthetic', review: summary ?? {}, operation: {
    action: action.id, id: 'approval', node: node.id, state: 'preview', scope: { app, instance: 'default' },
    created_at: 1, updated_at: 1, expires_at: Math.ceil(Date.now() / 1000) + 120,
  } }
  render(<Workspace.Provider value={dashboard}><ControlContext.Provider value={control}>
    {summary ? <Review draft={draft} close={vi.fn()} /> : <Reapproval status={status} />}
  </ControlContext.Provider></Workspace.Provider>)
  return control
}
const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement

it('previews just the selected application and existing generation once', () => {
  const { preview } = mount()
  expect(preview).not.toHaveBeenCalled()
  fireEvent.click(button('预演重新核准'))
  expect(preview).toHaveBeenCalledExactlyOnceWith(action.id, { app, instance: 'default', generation })
})

it.each(grants)('requires the whole-app grant %s for preview and confirmation', missing => {
  const scopes = grants.map(item => item === missing ? item.replace('codex', 'agy') : item)
  const { preview } = mount(undefined, scopes)
  expect(button('预演重新核准').disabled).toBe(true)
  fireEvent.click(button('预演重新核准'))
  expect(preview).not.toHaveBeenCalled()
  cleanup()
  mount(plan(), scopes)
  expect(button('确认执行').disabled).toBe(true)
})

it('renders one consent chain for all ordered candidates and a bundled selector renewal', () => {
  mount(plan())
  expect(screen.getByText(/备选 1 · 测试供应商 3 · 权重 2/)).toBeTruthy()
  expect(screen.getByText(/备选 2 · 测试供应商 4 · 权重 1/)).toBeTruthy()
  expect(screen.getByText(/routing-fixed · 0.2.1 → 0.3.0/)).toBeTruthy()
  expect(screen.getByText(/完整请求原文/)).toBeTruthy()
  expect(screen.getByText(new RegExp(pin.digest))).toBeTruthy()
  expect(button('确认执行').disabled).toBe(false)
})

it('keeps an independent selector and the old retry policy pinned', () => {
  const summary = plan()
  for (const row of [summary.before, summary.after]) {
    row.routing.selector = { id: 'custom', version: '3.2.0', digest: 'f'.repeat(64) }
    row.routing.allow_retry = true
  }
  expect(checkReapproval(summary, app, version)).toBeDefined()
  summary.after.routing.selector.version = '3.3.0'
  expect(checkReapproval(summary, app, version)).toBeUndefined()
})

it('accepts a pinned external release label and rejects missing digests or control characters', () => {
  function check(label: string, digest: string | null) {
    const summary = plan()
    for (const row of [summary.before, summary.after])
      row.routing.selector = { id: 'custom', version: label, digest }
    return checkReapproval(summary, app, version)
  }
  const hash = 'f'.repeat(64)
  expect(check('custom build 7', hash)).toBeDefined()
  expect(check('custom build 7', null)).toBeUndefined()
  for (const invalid of ['', ' ', 'custom\nbuild', 'build\u0085'])
    expect(check(invalid, hash)).toBeUndefined()
})

it('matches a later patch upgrade without rewriting the external selector or the candidate weights', () => {
  const summary = plan()
  for (const row of [summary.before, summary.after]) {
    row.routing.selector = { id: 'third-party', version: 'custom build 7', digest: 'd'.repeat(64) }
    row.routing.alternatives.pop()
    for (const candidate of [row, row.routing.alternatives[0].route])
      candidate.adapter.version = row === summary.before ? '0.3.0' : '0.3.1'
  }
  expect(checkReapproval(summary, app, '0.3.1')?.candidates.map(item => item.weight)).toEqual([7, 2])
  summary.after.routing.selector.digest = 'e'.repeat(64)
  expect(checkReapproval(summary, app, '0.3.1')).toBeUndefined()
})

it('refuses incompatible combinations of protocol, application and request filters', () => {
  const route = member(2, false)
  expect(pendingReapproval({ ...status, route: { ...route, protocol: 'anthropic' } }, version)).toBeUndefined()
  expect(pendingReapproval({ ...status, app: 'agy', route: { ...route, app: 'agy' } }, version)).toBeUndefined()
})

it('offers only canonical supported upgrades, never downgrades or non-release versions', () => {
  const change = (from: string) => {
    const saved = member(2, false)
    saved.adapter.version = from
    return pendingReapproval({ ...status, route: saved }, version)
  }
  for (const from of ['0.2.0', '0.2.10', '0.2.4294967295']) expect(change(from)).toBeDefined()
  for (const from of ['0.1.99', '0.2.4294967296', '0.2.01', '0.2', '0.2.1-rc1', '0.3.0', '0.10.0'])
    expect(change(from)).toBeUndefined()
})

it('rejects stale targets, changed phases, candidates, generations, routes or retry consent', () => {
  const invalid: ((p: ReturnType<typeof plan>) => void)[] = [
    p => { p.app = 'agy' },
    p => { p.before.generation = undefined },
    p => { p.before.routing.alternatives[0].route.generation = id(9) },
    p => { p.after.routing.alternatives[1].route.generation = generation },
    p => { p.after.routing.alternatives.reverse() },
    p => { p.after.routing.alternatives.pop() },
    p => { p.after.routing.alternatives[0].route.filters[0].digest = 'f'.repeat(64) },
    p => { p.after.routing.alternatives[1].route.provider_revision++ },
    p => { p.after.routing.selector.version = old },
    p => { p.after.routing.allow_retry = true },
    p => { p.after.routing.weight++ },
    p => { p.after.filters = [] },
    p => { p.after.adapter.digest = 'e'.repeat(64) },
    p => { p.after.adapter.version = old },
    p => { p.after.base_url += '/other' },
    p => { p.after.account_id = id(9) },
    p => { p.after.account_revision++ },
  ]
  for (const change of invalid) {
    const summary = plan()
    change(summary)
    expect(checkReapproval(summary, app, version)).toBeUndefined()
  }
  expect(pendingReapproval(status, old)).toBeUndefined()
  expect(pendingReapproval({ ...status, ready: true }, version)).toBeUndefined()
  mount(plan(), grants, 'other')
  expect(button('确认执行').disabled).toBe(true)
})

it('blocks both a changed request digest and the confirm request itself', () => {
  const summary = plan()
  for (const row of [summary.after, ...summary.after.routing.alternatives.map(a => a.route)]) {
    row.filters[0].digest = 'b'.repeat(64)
  }
  const { request } = mount(summary)
  const confirm = button('确认执行')
  expect(confirm.disabled).toBe(true)
  fireEvent.click(confirm)
  expect(request).not.toHaveBeenCalled()
})
