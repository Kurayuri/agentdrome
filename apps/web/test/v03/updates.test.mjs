// @vitest-environment jsdom
import { createElement as h } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { ControlContext } from '../../src/management/control'
import { Updates } from '../../src/management/updates/Updates'
import { available, validFleet, validReport } from '../../src/management/updates/model'

const active = { id: 'current', version: '0.3.9', sha256: '1'.repeat(64), platform: 'linux-x86_64', manager: 1, data: 1 }
const next = { ...active, id: 'next', version: '0.3.10', sha256: '2'.repeat(64) }
const report = {
  node: 'home', pid: 10, current: active, previous: null, healthy: true, maintenance: false, installation: null,
  key_id: '7'.repeat(64), releases: [active, next], history: [], free: 2000, required: 500,
}
const peer = {
  node: 'pilot', name: 'Pilot', online: true, observed: true, delegated: true,
  healthy: true, version: active.version, digest: active.sha256, phase: null,
  pilot: true, verified: false, rollback: false, allow: true, attempt: null,
}
const fleet = { installation: null, release: active, observed_at: 1, blocked: false, halted: false, peers: [peer] }

afterEach(cleanup)
function setup({ state = report, live, allowed = () => true } = {}) {
  const node = { id: 'home', role: live ? 'hub' : 'standalone' }
  const query = vi.fn(async action => action === 'updates.fleet' ? live : state)
  const preview = vi.fn()
  const control = { node, local: node, query, preview, allowed }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(h(QueryClientProvider, { client }, h(ControlContext.Provider, { value: control }, h(Updates))))
  return { query, preview, user: userEvent.setup() }
}

it('requires matching target identity, signed metadata and recognized receipt states', () => {
  expect(validReport(report, 'home')).toBe(true)
  expect(validReport(report, 'other')).toBe(false)
  expect(validFleet(fleet)).toBe(true)
  expect(validFleet({ ...fleet, peers: [{ ...peer, delegated: undefined }] })).toBe(false)
  for (const changed of [
    { key_id: null }, { installation: 5 }, { required: -1 }, { free: Infinity },
    { releases: [null] }, { current: { ...active, sha256: 'fake' } }, { history: [{ id: 'stale' }] },
  ]) expect(validReport({ ...report, ...changed }, 'home')).toBe(false)
})

it('compares canonical numeric versions and rejects unsupported protocols and data', () => {
  expect(available(next, active)).toBe(true)
  expect(available(active, next)).toBe(false)
  for (const change of [{ platform: 'other' }, { manager: 2 }, { data: 2 }]) {
    expect(available({ ...next, ...change }, active)).toBe(false)
  }
})

it('never reads, selects or submits packages without status delegation', () => {
  const { query } = setup({ allowed: () => false })
  expect(screen.getByText(/未委托版本查看权限/)).toBeTruthy()
  expect(query).not.toHaveBeenCalled()
  expect(screen.queryByRole('button')).toBeNull()
})

it('sends the signed release ID only, never a path, archive key or URL', async () => {
  const { preview, user } = setup()
  await user.click(await screen.findByRole('button', { name: '切换到 0.3.10' }))
  expect(preview).toHaveBeenCalledExactlyOnceWith('updates.local', { type: 'switch', release: 'next' })
  expect(screen.queryByRole('textbox')).toBeNull()
})

it('allows maintenance rollback but never a fresh upgrade or a cached grant', async () => {
  setup({ state: { ...report, maintenance: true, healthy: false, previous: { ...active, version: '0.3.8' } } })
  expect((await screen.findByRole('button', { name: '切换到 0.3.10' })).disabled).toBe(true)
  expect(screen.getByRole('button', { name: '回退到 0.3.8' }).disabled).toBe(false)
})

it('previews existing archives independently of free space needed for a new backup', async () => {
  const backup = { id: 'saved', bytes: 40, files: 2, sha256: 'a'.repeat(64) }
  const history = [{ id: backup.id, node: 'home', at: 1, change: { type: 'backup' },
    from: active, to: active, phase: 'healthy', backup }]
  const { preview, user } = setup({ state: { ...report, required: 10 ** 9, free: 10 ** 8, history } })
  expect((await screen.findByRole('button', { name: '创建加密备份' })).disabled).toBe(true)
  expect(screen.getByRole('button', { name: '切换到 0.3.10' }).disabled).toBe(true)
  await user.click(screen.getByRole('button', { name: '核验备份' }))
  await user.click(screen.getByRole('button', { name: '隔离恢复' }))
  expect(preview.mock.calls).toEqual([
    ['updates.archive', { type: 'verify', archive: 'saved' }],
    ['updates.archive', { type: 'restore', archive: 'saved' }],
  ])
})

it('blocks installation when the installation delegation is missing', async () => {
  setup({ live: { ...fleet, peers: [{ ...peer, delegated: false }] } })
  expect((await screen.findByRole('button', { name: '设为首台试点' })).disabled).toBe(true)
  expect(screen.getByText(/未委托版本安装/)).toBeTruthy()
})
