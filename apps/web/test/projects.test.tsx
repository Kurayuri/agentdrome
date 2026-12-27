// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, cleanup, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import {
  pin,
  profiles,
  history,
  reviewedItems,
  validateReview,
  instruction,
  type Profile,
} from '../src/projects/combinations'
import { referenceBundle } from '../src/projects/exchange'
import { TextDiff } from '../src/projects/Diff'
import { servers, templates, Templates } from '../src/projects/Inventory'
import { operation, type Item } from '../src/projects/controller'
import type { Dashboard } from '../src/dashboard'

afterEach(cleanup)
const hash = 'd'.repeat(64)
const entry: Item = { kind: 'prompt', id: 'review', revision: 6, enabled: true }
const server: Item = { kind: 'mcp', id: 'docs', revision: 2, enabled: false }
const profile: Profile = {
  workspace: '/tmp/demo',
  revision: 10,
  inherit: true,
  changed: false,
  items: [entry],
}
const change = {
  ...entry,
  source: 'workspace',
  status: 'ready',
  expect: hash,
  owner: { id: 'resources' },
  review: { capability: 'resources.plan', input: { id: 'review', revision: 6, enabled: true } },
  shared: true,
  changed: true,
}
const plan = {
  workspace: profile.workspace,
  revision: 10,
  global_revision: 2,
  native_changes: false,
  items: [change],
}
const check = {
  ...entry,
  status: 'preview',
  scope: 'user',
  operation: 'set',
  expect: hash,
  file: 'AGENTS.md',
  diff: { line: 1, removed: '', added: 'demo' },
  changed: true,
}
const template = { kind: 'prompt', id: 'review', version: '1.2.3', enabled: true, sha256: hash }
const mcp = { kind: 'mcp', id: 'docs', enabled: false, digest: hash }
const bundle = { format: 'agentdrome-project-v1', app: 'codex', items: [template, mcp] }

it('separates global and workspace revisions when saving', () => {
  const global = { workspace: null, revision: 2, items: [server], workspace_changed: false }
  const rows = profiles({ profiles: [global, { ...profile, workspace_changed: false }], global_revision: 2 })
  expect(pin(rows.profiles[0], 2)).toEqual({ if_revision: 2 })
  expect(pin(rows.profiles[1], 2)).toEqual({
    workspace: profile.workspace,
    if_revision: 10,
    if_global_revision: 2,
  })
  expect(() => profiles({ profiles: [global], global_revision: 0 })).toThrow()
  expect(() => profiles({ profiles: [global, global], global_revision: 2 })).toThrow()
})

it('keeps a changed workspace and an unknown receipt marked for review', () => {
  expect(profiles({ global_revision: 0, profiles: [profile] }).profiles[0].changed).toBe(true)
  expect(
    history({ records: [{ item: entry, receipt: 'record', at: 1, requires_review: true }] })[0].uncertain,
  ).toBe(true)
})

it('derives separate read-only operations from the chosen item', () => {
  expect(instruction(entry)).toEqual({ id: 'resources.plan', input: change.review.input })
  expect(instruction(server)).toEqual({
    id: 'mcp.plan',
    input: { id: 'docs', revision: 2, action: 'disable' },
  })
  expect(instruction({ kind: 'provider', id: 'a', revision: 1 })).toBeUndefined()
  expect(instruction({ kind: 'instance', id: 'b', revision: 1 })).toBeUndefined()
  expect(reviewedItems(plan, profile, 2)[0].entry).toEqual(entry)
  expect(validateReview(check, entry).expect).toBe(hash)
})

it.each([
  { workspace: null },
  { global_revision: 1 },
  { revision: 9 },
  { items: [] },
  { items: [change, change] },
  { native_changes: true },
])('refuses a mismatched combination %j', (patch) =>
  expect(() => reviewedItems({ ...plan, ...patch }, profile, 2)).toThrow(),
)

it.each([
  { id: 'other' },
  { revision: 7 },
  { enabled: false },
  { source: 'global' },
  { owner: { id: 'different' } },
  { expect: 'a' },
  { shared: false },
  { review: { ...change.review, capability: 'resources.set' } },
  { review: { ...change.review, input: { ...change.review.input, path: '/tmp/dir' } } },
])('refuses to act on a changed item or untrusted instruction %j', (patch) => {
  expect(() => reviewedItems({ ...plan, items: [{ ...change, ...patch }] }, profile, 2)).toThrow()
})

it.each([
  { revision: 7 },
  { expect: '' },
  { scope: 'default_client' },
  { enabled: false },
  { kind: 'skill' },
  { changed: false },
  { operation: 'rollback' },
  { diff: null },
  { status: 'applied' },
])('requires an independent compatible file preview %j', (patch) =>
  expect(() => validateReview({ ...check, ...patch }, entry)).toThrow(),
)

it('requires a safe MCP preview with the exact action', () => {
  const response = {
    ...server,
    scope: 'default_client',
    safe: true,
    action: 'disable',
    changed: true,
    verified: false,
    expect: hash,
    before: {},
    after: {},
  }
  expect(validateReview(response, server).expect).toBe(hash)
  expect(() => validateReview({ ...response, safe: false }, server)).toThrow()
  expect(() => validateReview({ ...response, action: 'detach' }, server)).toThrow()
})

it('renders Markdown differences as literal text, preserving indentation', () => {
  const markup = '<img src=x>\n   indented\n'
  const { container } = render(<TextDiff value={{ line: 3, removed: 'old', added: markup }} />)
  expect(screen.getByRole('region', { name: '正文差异' })).toBeTruthy()
  expect(container.querySelector('img')).toBeNull()
  expect(container.querySelector('pre.added')?.textContent).toEqual(markup)
})

it('limits automatic queries to the expected local built-in', () => {
  const local = { id: 'home', online: true }
  const action = {
    plugin: 'mcp',
    capability: { id: 'mcp.list', visibility: 'local', effect: 'read', version: 1 },
    app: 'codex',
    instance: 'default',
  }
  const plugin = { manifest: { id: 'mcp' }, enabled: true, builtin: true, status: 'ready' }
  function read(params: object = {}) {
    return operation(
      {
        local,
        actions: [action],
        snapshot: { node: local, plugins: [plugin], supports_expected_plugin: true, ...params },
      } as Dashboard,
      'codex',
      'mcp.list',
      'read',
    )
  }
  expect(read()).toBe(action)
  expect(read({ node: { id: 'peer', online: true } })).toBeUndefined()
  expect(read({ supports_expected_plugin: false })).toBeUndefined()
  expect(read({ plugins: [{ ...plugin, missing_grants: ['extra.read'] }] })).toBeUndefined()
  expect(read({ plugins: [{ ...plugin, builtin: false }] })).toBeUndefined()
  expect(read({ plugins: [{ ...plugin, enabled: false }] })).toBeUndefined()
  action.capability.version = 2
  expect(read()).toBeUndefined()
})

it('discards bodies, unknown payloads and secret values from list projections', () => {
  expect(JSON.stringify(servers({ servers: [{ ...server, token: 'private' }] }))).not.toContain('private')
  expect(JSON.stringify(templates({ items: [{ ...entry, content: 'private' }] }))).not.toContain('private')
  const pending = { app: 'agy', id: 'review' }
  expect(
    templates({ status: 'recovery_required', items: [], pending: { ...pending, temporary: 'private' } })
      .recovery,
  ).toEqual(pending)
  expect(() => templates({ status: 'recovery_required', items: [] })).toThrow()
  expect(() =>
    templates({ status: 'recovery_required', items: [], pending: { ...pending, app: 'unknown' } }),
  ).toThrow()
})

it('round trips selected public references only', () => {
  expect(referenceBundle(bundle, 'codex', [entry, server])).toEqual(bundle)
  expect(() => referenceBundle(bundle, 'agy')).toThrow()
  expect(() => referenceBundle(bundle, 'codex', [server, entry])).toThrow()
  expect(() => referenceBundle(bundle, 'codex', [entry])).toThrow()
  expect(() => referenceBundle({ ...bundle, workspace: '/private' }, 'codex')).toThrow()
})

it.each([
  [{ ...template, content: 'private' }],
  [{ ...mcp, url: 'private' }],
  [{ ...mcp, token: 'private' }],
  [template, template],
  [{ ...template, sha256: 'a' }],
  [{ kind: 'instance', id: 'a' }],
  [{ ...mcp, id: '../private' }],
  [],
])('refuses unknown, ambiguous or incomplete public items', (...items) => {
  expect(() => referenceBundle({ ...bundle, items }, 'codex')).toThrow()
})

function inventory(app: string, result: object) {
  const catalog = {
    app,
    node: 'local',
    read: () => ({}),
    write: () => ({}),
    open: () => {},
    inspect: async () => result,
  } as unknown as import('../src/projects/controller').Catalog
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <Templates catalog={catalog} />
    </QueryClientProvider>,
  )
}

it('directs recovery to the application that started publishing', async () => {
  const interrupted = { status: 'recovery_required', items: [], pending: { app: 'agy', id: 'guide' } }
  const first = inventory('codex', interrupted)
  await screen.findByText(/Antigravity 的 guide 发布未完成/)
  expect(screen.queryByText('核对发布状态')).toBeNull()
  first.unmount()
  inventory('agy', interrupted)
  await screen.findByText('核对发布状态')
})

it('can release a disabled undo record even if the other application still uses the template', async () => {
  inventory('codex', {
    items: [
      {
        ...entry,
        status: 'unavailable',
        enabled_apps: ['agy'],
        enabled: false,
        rollback: { receipt: 'receipt' },
      },
    ],
  })
  await screen.findByText('解除旧目录回退记录')
  expect(screen.queryByText('回退')).toBeNull()
  expect(screen.queryByText('卸载')).toBeNull()
})
