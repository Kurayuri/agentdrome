// @vitest-environment jsdom
import { useState } from 'react'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { Accounts } from '../src/Accounts'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import { discover, type Capability, type Plugin, type Request, type Snapshot } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { Plugins } from '../src/Plugins'

const home = { id: 'home', online: true, name: 'Studio', role: 'hub', last_seen: 0 } as const

function capability(
  id: string,
  effect: Capability['effect'] = 'read',
  visibility: Capability['visibility'] = 'local',
): Capability {
  return {
    id,
    title: id,
    description: '',
    version: 1,
    resource: '',
    presentation: '',
    effect,
    visibility,
    output_schema: {},
    input_schema: {},
  }
}

const edit: Capability = {
  ...capability('account.save', 'write'),
  input_schema: {
    required: ['name', 'app', 'kind', 'custody'],
    properties: {
      id: { type: 'string' }, name: { type: 'string' }, app: { type: 'string' },
      kind: { type: 'string' }, custody: { type: 'string' },
      api_key: { type: 'string', writeOnly: true, format: 'password' },
      nodes: { type: 'array', items: { type: 'string' } },
      tags: { type: 'array', items: { type: 'string' } },
      group: { type: 'string' },
      if_revision: { type: 'integer', minimum: 1 },
    },
  },
}

function plugin(id: string, enabled: boolean, capabilities: Capability[], apps: string[] = []): Plugin {
  return {
    builtin: id !== 'accounts-reauth',
    enabled,
    status: enabled ? 'ready' : 'disabled',
    grants: ['provider.references'],
    manifest: {
      id, name: id, version: '1', description: '', protocol: 1, apps, instances: [],
      permissions: ['vault'], requires: ['provider.references', 'provider.list'], capabilities,
    },
  }
}

function registry(reverse = false): Snapshot {
  const members = [
    capability('account.list', 'read', 'public'),
    structuredClone(edit),
    capability('account.resolve', 'read', 'private'),
  ]
  const capabilities = [
    ...members,
    capability('account.snapshot', 'read', 'private'),
    capability('account.restore', 'write', 'private'),
  ]
  const owner = reverse ? 'accounts-reauth' : 'accounts'
  return {
    node: home,
    host_version: '0.2.0',
    supports_expected_plugin: true,
    nodes: [],
    bindings: members.map((c) => ({ capability: c.id, app: '', instance: '', plugin: owner })),
    requires_transfer: members.map((c) => c.id),
    groups: [{ scope: 'global', members: members.map((c) => c.id) }],
    plugins: [
      plugin('accounts', !reverse, capabilities),
      plugin('accounts-reauth', reverse, structuredClone(capabilities)),
      plugin('callers', true, [capability('caller.list'), capability('caller.save', 'write')], ['codex']),
    ],
  }
}

function renderPage(snapshot: Snapshot, page: 'plugins' | 'accounts' = 'plugins') {
  const api = apiClient('test', vi.fn())
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  function Page({ snapshot }: { snapshot: Snapshot }) {
    const [request, launch] = useState<Request>()
    return (
      <QueryClientProvider client={client}>
        <Workspace.Provider
          value={{
            api,
            local: home,
            snapshot,
            nodes: [home],
            launch,
            switchTo: vi.fn(),
            ...discover(snapshot, home.id === snapshot.node.id),
          }}
        >
          {page === 'plugins' ? <Plugins /> : <Accounts />}
          {request && <ActionDialog request={request} onClose={() => launch(undefined)} />}
        </Workspace.Provider>
      </QueryClientProvider>
    )
  }
  const view = render(<Page snapshot={snapshot} />)
  return (next: Snapshot) => view.rerender(<Page snapshot={next} />)
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

it('copies only trusted local steps without any RPC, including authorization and reverse transfer', async () => {
  vi.stubGlobal('fetch', vi.fn())
  const user = userEvent.setup()
  const copy = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue()
  const original = registry()
  const [candidate] = original.plugins.splice(1, 1)
  const update = renderPage(original)
  const guide = () => within(screen.getByRole('region', { name: '账号库迁移' }))
  await user.click(guide().getByText(/本机终端步骤/))
  await user.click(guide().getByRole('button', { name: '复制安装命令' }))
  expect(copy).toHaveBeenLastCalledWith(
    './agentdrome plugin install ./agentdrome-accounts-reauth --trust --allow provider.references',
  )
  expect(guide().queryByText(/--reauthorize/)).toBeNull()
  update({ ...original, plugins: [...original.plugins, { ...candidate, grants: [] }] })
  expect(guide().getByText('./agentdrome plugin authorize accounts-reauth --allow provider.references')).toBeTruthy()
  expect(guide().queryByText(/plugin replace/)).toBeNull()
  update(registry())
  expect(screen.queryByRole('button', { name: '解绑' })).toBeNull()
  expect(screen.queryByRole('button', { name: '启用' })).toBeNull()
  expect(guide().getByText(/外置密钥文件/)).toBeTruthy()
  expect(guide().getByText(/--overwrite/)).toBeTruthy()
  const forward = './agentdrome plugin replace accounts accounts-reauth --group accounts'
  await user.click(guide().getByRole('button', { name: '复制迁移预演' }))
  expect(copy).toHaveBeenLastCalledWith(forward)
  update(registry(true))
  const reverse = './agentdrome plugin replace accounts-reauth accounts --group accounts'
  expect(guide().getByText(reverse)).toBeTruthy()
  await user.click(guide().getByRole('button', { name: '复制确认模板' }))
  expect(copy).toHaveBeenLastCalledWith(reverse + " --expect '<plan_sha256>' --reauthorize --apply")
  expect(document.querySelector('input[type=file]')).toBeNull()
  expect(fetch).not.toHaveBeenCalled()
})

it('hides guidance for peers, partial candidates, ambiguous owners and legacy hosts', () => {
  const remote = { ...registry(), node: { ...home, id: 'remote' } }
  const update = renderPage(remote)
  const hidden = () => expect(screen.queryByText('账号库迁移')).toBeNull()
  hidden()
  update({ ...registry(), node: { ...home, online: false } })
  hidden()
  update({ ...registry(), requires_transfer: [] })
  hidden()
  const invalid = registry()
  invalid.plugins[1].manifest.capabilities.pop()
  update(invalid)
  hidden()
  const scoped = registry()
  scoped.plugins[1].manifest.apps.push('codex')
  update(scoped)
  hidden()
  const untrusted = registry()
  untrusted.plugins[1].manifest.permissions.push('network')
  update(untrusted)
  hidden()
  const extra = registry()
  extra.plugins[1].grants?.push('account.resolve')
  update(extra)
  hidden()
  const aliases = registry()
  aliases.bindings[1].plugin = 'unknown'
  update(aliases)
  hidden()
  const leaked = registry()
  leaked.plugins[1].manifest.capabilities.at(-1)!.visibility = 'public'
  leaked.plugins[0].manifest.capabilities.push(capability('plugin.replace', 'write', 'public'))
  update(leaked)
  hidden()
  expect(screen.queryByText('account.restore')).toBeNull()
  expect(screen.queryByText('plugin.replace')).toBeNull()
})

const pending = {
  id: 'kept', app: 'codex', name: '开发账号', kind: 'api_key', status: 'unavailable',
  custody: 'hub', nodes: ['prior-device'], expiry: { 'prior-device': 9000 },
  revision: 7, group: 'Demo', tags: ['prior-tag'],
}
function responses(account = pending, conflict?: 'preview' | 'confirm') {
  const requests: {
    capability?: string
    node: string
    input?: unknown
    operation_id?: string
    expected_plugin?: string
  }[] = []
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    requests.push(body)
    if (body.capability === 'account.list')
      return Response.json({ status: 'ok', result: { accounts: [account] } })
    if (
      (conflict === 'preview' && body.capability === 'account.save') ||
      (conflict === 'confirm' && url.endsWith('/confirm'))
    )
      return Response.json({ error: { code: 'conflict' } }, { status: 409 })
    if (body.capability === 'account.save')
      return Response.json({
        status: 'preview', operation_id: 'once',
        result: { previous: account, replace_secret: true, api_key: 'synthetic-only' },
      })
    if (body.capability === 'caller.list')
      return Response.json({ status: 'ok', result: { callers: [] } })
    if (url.endsWith('/confirm')) return Response.json({ status: 'ok', result: { status: 'ready' } })
    throw new Error('Unexpected action')
  })
  return requests
}

it('reuses local account editing and existing grants after transfer, keeps callers accessible', async () => {
  const requests = responses()
  const user = userEvent.setup()
  renderPage(registry(true), 'accounts')
  await user.click(await screen.findByRole('button', { name: '补录密钥' }))
  const dialog = within(screen.getByRole('dialog'))
  const key = dialog.getByLabelText(/API Key/) as HTMLInputElement
  expect(key.type).toBe('password')
  expect(key.required).toBe(true)
  expect(key.value).toBe('')
  expect(dialog.getByText(/保留当前分组、标签和节点授权/)).toBeTruthy()
  expect(dialog.queryByLabelText(/prior-device/)).toBeNull()
  for (const name of ['nodes', 'tags', 'group', 'if_revision']) {
    expect(document.querySelector('[name="' + name + '"]')).toBeNull()
  }
  await user.type(key, 'synthetic-only')
  await user.click(dialog.getByRole('button', { name: '预览操作' }))
  await dialog.findByRole('button', { name: '确认执行' })
  expect(document.body.innerHTML).not.toContain('synthetic-only')
  expect(requests.map((r) => r.capability)).toEqual(['account.list', 'account.save'])
  expect(requests[0]).not.toHaveProperty('expected_plugin')
  expect(requests.at(-1)?.expected_plugin).toBe('accounts-reauth')
  expect(requests.at(-1)?.input).toEqual({
    id: pending.id, app: pending.app, name: pending.name, kind: pending.kind, custody: pending.custody,
    if_revision: pending.revision, api_key: 'synthetic-only',
  })
  await user.click(dialog.getByRole('button', { name: '确认执行' }))
  await dialog.findByText('操作已完成')
  expect(requests[2]).toEqual({ node: home.id, operation_id: 'once' })
  await user.click(dialog.getByRole('button', { name: '关闭窗口' }))
  await user.click(screen.getByRole('button', { name: '查看调用方' }))
  await screen.findByText('该应用尚无调用方')
  expect(screen.getByRole('button', { name: '新建调用方' })).toBeTruthy()
  expect(requests.at(-1)?.capability).toBe('caller.list')
})

it('drops stale credential entry after an ownership change and never offers reauthorization remotely', async () => {
  const requests = responses()
  const user = userEvent.setup()
  const update = renderPage(registry(true), 'accounts')
  await user.click(await screen.findByRole('button', { name: '补录密钥' }))
  await user.type(within(screen.getByRole('dialog')).getByLabelText(/API Key/), 'synthetic-only')
  update(registry())
  await screen.findByText(/本机账号库已切换/)
  expect(document.querySelector('input[type=password]')).toBeNull()
  expect(screen.queryByRole('button', { name: '预览操作' })).toBeNull()
  cleanup()
  renderPage({ ...registry(true), node: { ...home, id: 'peer' } }, 'accounts')
  await screen.findByText('待补录密钥')
  expect(screen.queryByRole('button', { name: '补录密钥' })).toBeNull()
  expect(requests.every((r) => r.capability === 'account.list')).toBe(true)
})

it.each(['preview', 'confirm'] as const)('discards an old local form on %s conflict before a snapshot refresh', async (phase) => {
  const requests = responses(pending, phase)
  const user = userEvent.setup()
  const update = renderPage(registry(), 'accounts')
  await user.click(await screen.findByRole('button', { name: '补录密钥' }))
  const dialog = within(screen.getByRole('dialog'))
  await user.type(dialog.getByLabelText(/API Key/), 'synthetic-only')
  await user.click(dialog.getByRole('button', { name: '预览操作' }))
  if (phase === 'confirm') await user.click(await dialog.findByRole('button', { name: '确认执行' }))
  await dialog.findByText(/关闭窗口并刷新/)
  // A later stale refresh must not turn the rejected form back into a valid one.
  update(registry())
  expect(document.querySelector('input[type=password]')).toBeNull()
  expect(dialog.queryByRole('button', { name: '预览操作' })).toBeNull()
  expect(dialog.queryByRole('button', { name: '确认执行' })).toBeNull()
  const saves = requests.filter((r) => r.capability === 'account.save')
  expect(saves).toHaveLength(1)
  expect(saves[0].expected_plugin).toBe('accounts')
  expect(saves[0].input).toMatchObject({ if_revision: pending.revision })
  expect(requests.filter((r) => r.operation_id)).toHaveLength(phase === 'confirm' ? 1 : 0)
})

it('ordinary edits keep their original revision and editable fields', async () => {
  const requests = responses({ ...pending, status: 'ready' })
  const user = userEvent.setup()
  renderPage(registry(), 'accounts')
  await user.click(await screen.findByRole('button', { name: '编辑' }))
  const dialog = within(screen.getByRole('dialog'))
  expect((dialog.getByLabelText(/prior-device/) as HTMLInputElement).checked).toBe(true)
  expect(document.querySelector('[name="if_revision"]')).toBeNull()
  await user.click(dialog.getByRole('button', { name: '预览操作' }))
  await dialog.findByRole('button', { name: '确认执行' })
  expect(requests.at(-1)?.expected_plugin).toBe('accounts')
  expect(requests.at(-1)?.input).toEqual({
    id: pending.id, app: pending.app, name: pending.name, kind: pending.kind, custody: pending.custody,
    if_revision: pending.revision, nodes: pending.nodes, group: pending.group, tags: pending.tags,
  })
})

it.each([
  { version: '0.2.0', pin: undefined, revision: false },
  { version: '0.2.0', pin: false, revision: true },
  { version: '0.2.0', pin: true, revision: false },
  { version: '0.3.0', pin: true, revision: true },
])('uses advertised account preconditions on $version (pin=$pin, revision=$revision)', async ({ version, pin, revision }) => {
  const requests = responses()
  const user = userEvent.setup()
  const snapshot = registry()
  snapshot.host_version = version
  if (pin === undefined) delete snapshot.supports_expected_plugin
  else snapshot.supports_expected_plugin = pin
  if (!revision) delete snapshot.plugins[0].manifest.capabilities[1].input_schema.properties!.if_revision
  renderPage(snapshot, 'accounts')
  await user.click(await screen.findByRole('button', { name: '补录密钥' }))
  const dialog = within(screen.getByRole('dialog'))
  await user.type(dialog.getByLabelText(/API Key/), 'synthetic-only')
  await user.click(dialog.getByRole('button', { name: '预览操作' }))
  await dialog.findByRole('button', { name: '确认执行' })
  const request = requests.at(-1)!
  expect(request.expected_plugin).toBe(pin ? 'accounts' : undefined)
  if (revision) expect(request.input).toHaveProperty('if_revision', pending.revision)
  else expect(request.input).not.toHaveProperty('if_revision')
  for (const key of ['nodes', 'tags', 'group']) expect(request.input).not.toHaveProperty(key)
})

it('never attaches the local expected owner to a peer request', async () => {
  const requests = responses()
  const action = discover(registry(), true).actions.find((a) => a.capability.id === 'account.save')!
  await apiClient('test', vi.fn()).invoke('peer', action, {}, { localNode: home.id })
  expect(requests[0]).not.toHaveProperty('expected_plugin')
})
