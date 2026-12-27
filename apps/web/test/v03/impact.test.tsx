// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { Fields, Host } from '../../src/contracts'
import { ControlContext, type Action, type Control } from '../../src/management/control'
import { extractImpact, validImpact } from '../../src/management/plugins/impact-model'
import { Review, type Draft } from '../../src/management/review'

afterEach(cleanup)
const node: Host = { id: 'node-a', name: '甲', role: 'node', online: true, last_seen: 0 }
const scope = { app: 'codex', instance: 'night' }
const step = { plugin: 'reader', capability: 'brief.show', version: 1 }
const before = { plugin: 'reader', status: 'ready', chain: [step], reason: null, chain_omitted: 0 }
const after = { ...before, status: 'waiting', reason: 'forbidden',
  chain: [step, { plugin: 'source', capability: 'meter.read', version: 1 }] }
const row = { ...scope, capability: 'brief.show', version: 1, scope: 'target', kind: 'pause', reason: 'forbidden', before, after }
const summary = { pause: 1, resume: 0, switch: 0, change: 0, authorization: 0 }
const report = { node: node.id, registry_digest: 'd'.repeat(64), complete: true, omitted: 0, changes: [row], grants: [], summary }

function modal(id: string, review: Fields) {
  const action: Action = {
    id, permission: id, title: id, risk: 'change', allowed: true, version: 1, minimum_host: '0.3.0',
    cancel: 'preview', scoped: id === 'plugins.bind', app_scoped: id === 'handoff.managed', local_only: false,
  }
  const draft: Draft = { action, ticket: 'synthetic', review,
    operation: { id: 'preview', node: node.id, state: 'preview', action: id, scope,
      created_at: 0, updated_at: 0, expires_at: Math.ceil(Date.now() / 1000) + 60 } }
  const control = { node, request: vi.fn() } as unknown as Control
  render(<ControlContext.Provider value={control}><Review draft={draft} close={vi.fn()} /></ControlContext.Provider>)
  return control.request
}

const confirm = () => screen.getByRole('button', { name: '确认执行' }) as HTMLButtonElement

it('keeps file and handoff fields visible and extracts each report only once', async () => {
  const request = modal('plugins.upgrade', {
    file: { sha256: 'a'.repeat(64) }, program: { id: 'reader', version: '1.1.0', impact: report },
  })
  await screen.findByRole('region', { name: '能力影响预览' })
  expect(screen.getByText('1.1.0')).toBeTruthy()
  expect(screen.getByText('a'.repeat(64))).toBeTruthy()
  expect(screen.getAllByText(/d{64}/)).toHaveLength(1)
  expect(screen.getByRole('article', { name: '暂停 brief.show · Codex / night' })).toBeTruthy()
  expect(screen.getByText('meter.read · v1 · source')).toBeTruthy()
  expect(confirm().disabled).toBe(false)
  expect(request).not.toHaveBeenCalled()
  cleanup()
  modal('handoff.managed', { records: 217, plan_sha256: 'b'.repeat(64), impact: report })
  await screen.findByRole('region', { name: '能力影响预览' })
  expect(screen.getByText('217')).toBeTruthy()
  expect(screen.getByText('b'.repeat(64))).toBeTruthy()
  expect(confirm().disabled).toBe(false)
})

it('shows truncation warnings, grant changes and the two ends of a long chain while allowing revocation', async () => {
  const chain = [step, ...Array.from({ length: 15 }, (_, i) => ({ ...step, capability: 'link' + i }))]
  const impact = { ...report, complete: false, omitted: 7,
    summary: { ...summary, pause: 8, authorization: 1 }, grants: [{ plugin: 'reader', added: [], removed: ['meter.read'] }],
    changes: [{ ...row, after: { ...after, chain, chain_omitted: 6 } }] }
  modal('plugins.authorize', { impact })
  await screen.findByText(/7 项已计入汇总/)
  expect(screen.getByText('省略中间 6 项')).toBeTruthy()
  expect(screen.getByText('link14 · v1 · reader')).toBeTruthy()
  expect(screen.getByText('撤回 meter.read')).toBeTruthy()
  expect(confirm().disabled).toBe(false)
  expect(validImpact({ ...report, complete: false }, node.id)).toBe(true)
})

it.each([
  { node: 'node-b' }, { registry_digest: '' }, { omitted: 1 }, { summary: { ...summary, pause: 5 } },
  { changes: [{ ...row, instance: 'elsewhere' }] }, { changes: [{ ...row, app: 'other' }] },
  { changes: [{ ...row, after: { ...after, chain: [] } }] },
  { grants: [{ plugin: 'reader', removed: ['private.scope'], added: [] }], summary: { ...summary, authorization: 1 } },
])('rejects a malformed or out-of-scope delegated review %#', async fields => {
  const request = modal('plugins.bind', { impact: { ...report, ...fields } })
  await screen.findByText(/影响报告与目标或操作范围不符/)
  expect(confirm().disabled).toBe(true)
  expect(screen.queryByText(/elsewhere|private\.scope/)).toBeNull()
  expect(request).not.toHaveBeenCalled()
})

it('applies an entire application only to application actions and leaves unrelated data untouched', () => {
  const other = { ...report, changes: [{ ...row, instance: 'other' }] }
  for (const action of ['handoff.managed', 'plugins.bind_application', 'plugins.unbind_application']) {
    expect(extractImpact(action, { impact: other }, node.id, scope).report).toBe(other)
    expect(extractImpact(action, { impact: other }, node.id, { ...scope, app: 'agy' }).invalid).toBe(true)
  }
  expect(extractImpact('plugins.enable', {}, node.id, scope).missing).toBe(true)
  expect(extractImpact('plugins.enable', { impact: null }, node.id, scope).invalid).toBe(true)
  const details = { impact: 'existing account summary' }
  expect(extractImpact('accounts.remove', details, node.id, scope)).toEqual({ details })
})

it('checks the fixed default binding and retains the impact on consumers across applications', async () => {
  const binding = { app: '', instance: 'default', plugin: 'usage-brief-ts', capability: 'brief.show' }
  const impact = { ...report, summary: { ...summary, pause: 2 },
    changes: [{ ...row, instance: 'default' }, { ...row, app: 'agy', instance: 'default' }] }
  const warning = '影响所有应用的默认实例。具体应用的绑定仍优先。'
  const review = { binding, bindings: [binding], warning, impact }
  const request = modal('plugins.bind_default', review)
  await screen.findByRole('region', { name: '能力影响预览' })
  expect(screen.getAllByRole('article')).toHaveLength(2)
  expect(screen.getByText(warning)).toBeTruthy()
  expect(confirm().disabled).toBe(false)
  expect(request).not.toHaveBeenCalled()
  cleanup()
  modal('plugins.bind_default', { binding, bindings: [binding], warning })
  await screen.findByText(/影响报告与目标或操作范围不符/)
  expect(confirm().disabled).toBe(true)
  for (const bad of [
    { warning: '' }, { bindings: [] }, { bindings: [binding, binding] },
    { bindings: [{ ...binding, app: 'codex' }] }, { bindings: [{ ...binding, instance: '' }] },
    { binding: { ...binding, plugin: 'other' } }, { impact: { ...impact, node: 'other' } },
  ]) expect(extractImpact('plugins.bind_default', { ...review, ...bad }, node.id, scope).invalid).toBe(true)
})
