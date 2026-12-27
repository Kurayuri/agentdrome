// @vitest-environment jsdom
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { Accounts } from '../src/Accounts'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import type { Capability, Fields, Plugin, Request, Schema, Snapshot } from '../src/contracts'
import { Workspace } from '../src/dashboard'
import { consoleDiscovery } from '../src/native/actions'
import { sameSelection } from '../src/native/commands'

const app = 'demo-cli'
const owner = 'native-example'
const home = { id: 'home', role: 'standalone', name: 'Home', online: true, last_seen: 0 } as const
const account = {
  id: 'aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa', name: 'Demo user', app, revision: 7,
  kind: 'native', custody: 'local', nodes: [], status: 'login_required',
}
const provider = {
  id: 'p', app, name: 'Demo provider', protocol: 'native', account_id: account.id, custody: 'local',
  revision: 3, model: 'local-test', base_url: '', assigned: false,
}
const id = 'bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb'
const command = "agentdrome --home '/tmp/synthetic' launch demo-cli"
const login = command + ' --account ' + account.id + ' -- login'
const instance = {
  id, account_id: account.id, name: 'Sample', args: [], status: 'configured', command: command + ' --instance ' + id,
}
const metadata = [
  { app: 'codex', native: true, direct: 'responses', proxy_only: ['chat', 'anthropic'] },
  { app, native: true, direct: null, proxy_only: [] },
]

function save(type: 'provider' | 'account'): Schema {
  const common = {
    name: { type: 'string' },
    app: { type: 'string', enum: ['codex', app] },
  }
  return {
    'x-native-apps': metadata,
    required: ['name', 'app', ...(type === 'provider' ? ['account_id', 'protocol', 'model'] : ['kind', 'custody'])],
    properties: type === 'provider' ? {
      ...common, protocol: { type: 'string', enum: ['native', 'responses', 'chat', 'anthropic'] },
      account_id: { type: 'string' }, base_url: { type: 'string' }, model: { type: 'string' },
      balance_method: { type: 'string', enum: ['none', 'deepseek'] },
    } : {
      ...common, kind: { type: 'string', enum: ['native', 'api_key'] },
      custody: { type: 'string', enum: ['local', 'hub'] }, api_key: { type: 'string', writeOnly: true },
    },
  }
}

function cap(id: string, visibility: Capability['visibility'], effect: Capability['effect'] = 'read', input_schema: Schema = {}): Capability {
  return { id, visibility, effect, input_schema, title: id, description: '', resource: '', version: 1, output_schema: {}, presentation: '' }
}

function entry(id: string, apps: string[], capabilities: Capability[]): Plugin {
  return {
    status: 'ready', enabled: true, builtin: id !== owner, missing_grants: [],
    manifest: {
      name: id, id, apps, capabilities, requires: [], permissions: [], instances: ['default'],
      version: '1', protocol: 1, description: '',
    },
  }
}

function registry(): Snapshot {
  const managed = [
    cap('provider.activate', 'public', 'write'), cap('instance.list', 'local'),
    cap('instance.save', 'local', 'write'), cap('runtime.launch', 'private'),
  ]
  return {
    node: home, nodes: [], supports_expected_plugin: true,
    bindings: [], groups: [{ scope: 'target', members: managed.map((c) => c.id), target_owners: { [app]: owner } }],
    plugins: [
      entry('accounts', [], [cap('account.list', 'public'), cap('account.save', 'local', 'write', save('account'))]),
      entry('providers', [], [cap('provider.list', 'public'), cap('provider.save', 'local', 'write', save('provider'))]),
      entry(owner, [app], [...managed, cap('account.login', 'public'), cap('account.status', 'public'), cap('account.verify', 'local')]),
    ],
  }
}

const selected = { app, scope: 'managed_cli', account_id: account.id, account_revision: account.revision }
function mount(results: Fields = {}) {
  const api = apiClient('synthetic', vi.fn())
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const calls: { capability: string; expected_plugin?: string; input: Fields }[] = []
  const reads: Fields = {
    'account.status': { status: 'signed_out', source: 'default' },
    'account.list': { accounts: [account, { ...account, app: 'codex', kind: 'api_key', id: 'codex-key' }] },
    'provider.list': { providers: [provider] },
    'instance.list': { app, instances: [instance] },
    'account.login': { ...selected, status: 'action_required', command: login },
    'account.verify': { ...selected, instance: 'default', status: 'verified', verified: true, login_status: 'authenticated', message: '匹配' },
    ...results,
  }
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    expect(url).toBe('/api/v1/invoke')
    const body = JSON.parse(String(init.body))
    calls.push(body)
    if (Object.hasOwn(reads, body.capability)) return Response.json({ status: 'ok', result: reads[body.capability] })
    const result = body.capability === 'provider.activate'
      ? { ...selected, provider_id: 'p', revision: 3, protocol: 'native', command, login }
      : { status: 'preview' }
    return Response.json({ status: 'preview', operation_id: 'test', result })
  })
  function Host({ snapshot }: { snapshot: Snapshot }) {
    const [request, launch] = useState<Request>()
    return <QueryClientProvider client={client}>
      <Workspace.Provider value={{
        api, local: home, nodes: [home], snapshot, ...consoleDiscovery(snapshot, snapshot.node.id === home.id),
        launch, switchTo: vi.fn(),
      }}>
        <Accounts />
        {request && <ActionDialog request={request} onClose={() => launch(undefined)} />}
      </Workspace.Provider>
    </QueryClientProvider>
  }
  const page = render(<Host snapshot={registry()} />)
  return {
    calls, user: userEvent.setup(),
    change: (snapshot: Snapshot) => page.rerender(<Host snapshot={snapshot} />),
  }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const modal = () => within(screen.getByRole('dialog'))
const field = (name: string) => screen.getByRole('dialog').querySelector('[name="' + name + '"]') as HTMLSelectElement
const options = (name: string) => [...field(name).options].map((el) => el.value).filter(Boolean)

it('drops an unsubmitted credential when switching to a native-only account', async () => {
  const { calls, user } = mount()
  await user.click(await screen.findByText('添加账号'))
  await user.type(field('name'), 'Isolated')
  await user.selectOptions(field('app'), 'codex')
  await user.selectOptions(field('kind'), 'api_key')
  await user.type(field('api_key'), 'synthetic-value')
  await user.selectOptions(field('app'), app)
  expect(options('kind')).toEqual(['native'])
  expect(field('api_key')).toBeNull()
  expect(field('custody').value).toBe('local')
  await user.click(modal().getByText('预览操作'))
  expect(calls.at(-1)).toMatchObject({
    capability: 'account.save', expected_plugin: 'accounts',
    input: { name: 'Isolated', app, custody: 'local', kind: 'native' },
  })
  expect(JSON.stringify(calls)).not.toContain('synthetic-value')
})

it('limits a provider to local accounts and the protocol advertised for the selected app', async () => {
  const { calls, user } = mount()
  await screen.findByText('Demo provider')
  await user.click(screen.getByText('添加供应商'))
  await user.selectOptions(field('app'), 'codex')
  await user.selectOptions(field('account_id'), 'codex-key')
  expect(options('protocol')).toEqual(['responses', 'chat', 'anthropic'])
  await user.selectOptions(field('protocol'), 'chat')
  await user.type(field('base_url'), 'https://example.invalid')
  await user.selectOptions(field('app'), app)
  expect(options('account_id')).toEqual([account.id])
  expect(field('account_id').value).toBe('')
  await user.selectOptions(field('account_id'), account.id)
  expect(options('protocol')).toEqual(['native'])
  expect(field('balance_method')).toBeNull()
  expect(field('base_url')).toBeNull()
  await user.type(field('name'), 'Test')
  await user.type(field('model'), 'demo')
  await user.click(modal().getByText('预览操作'))
  expect(calls.at(-1)?.expected_plugin).toBe('providers')
  expect(calls.at(-1)?.input).toEqual({ name: 'Test', app, account_id: account.id, protocol: 'native', model: 'demo' })
})

it('pins reads, explicit identity verification, managed instances and activation to the target owner', async () => {
  const { calls, user } = mount()
  const row = await screen.findByRole('row', { name: new RegExp(account.id) })
  await user.click(within(row).getByText('登录指引'))
  await user.click(modal().getByText('查询'))
  await modal().findByText(login)
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
  await user.click(modal().getByText('我已完成，核实登录'))
  await modal().findByText('已验证')
  expect(calls.find((c) => c.capability === 'account.verify')?.input)
    .toEqual({ account_id: account.id, account_revision: 7 })
  expect(calls.at(-1)?.capability).toBe('account.status')
  await user.click(modal().getByText('关闭窗口'))
  await user.click(screen.getByText('受管实例'))
  await screen.findByText(instance.command)
  await user.click(screen.getByText('启用'))
  await user.click(modal().getByText('预览操作'))
  await modal().findByText(command)
  expect(calls.at(-1)?.input).toEqual({ provider_id: provider.id })
  expect(calls.filter((c) => c.expected_plugin === owner).map((c) => c.capability)).toEqual([
    'account.status', 'account.login', 'account.verify', 'account.status', 'instance.list', 'provider.activate',
  ])
})

it('rejects substituted instructions and discards the open dialog after an owner change', async () => {
  const { change, calls, user } = mount({ 'account.login': { ...selected, status: 'action_required', command: login + ' EXTRA' } })
  const row = await screen.findByRole('row', { name: new RegExp(account.id) })
  await user.click(within(row).getByText('登录指引'))
  await user.click(modal().getByText('查询'))
  await modal().findByText(/登录指引与所选目标不一致/)
  expect(document.body.textContent).not.toContain('EXTRA')
  const next = registry()
  next.groups![0].target_owners = { [app]: null }
  change(next)
  expect(modal().getByText(/无法核对当前应用/)).toBeTruthy()
  expect(screen.queryByText('我已完成，核实登录')).toBeNull()
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
})

it('withholds commands when the host, native owner, or catalogs cannot authorize the example', () => {
  const signed = registry()
  const count = (snapshot: Snapshot, local = true) =>
    consoleDiscovery(snapshot, local).actions.filter((a) => a.app === app).length
  expect(count(signed)).toBe(6)
  expect(count(signed, false)).toBe(0)
  signed.plugins.push(entry('unrelated', [app], [cap('runtime.start', 'public', 'write')]))
  expect(count(signed)).toBe(6)
  for (const alter of [
    (s: Snapshot) => { s.node = { ...home, role: 'hub' } },
    (s: Snapshot) => { s.supports_expected_plugin = undefined },
    (s: Snapshot) => { s.groups = [] },
    (s: Snapshot) => { s.plugins[2].enabled = false },
    (s: Snapshot) => { s.plugins[2].missing_grants = ['provider.get'] },
    (s: Snapshot) => { s.plugins[2].manifest.id = 'other' },
    (s: Snapshot) => { s.plugins[1].manifest.capabilities[1].input_schema = {} },
    (s: Snapshot) => { s.plugins[0].manifest.capabilities[1].input_schema = {} },
  ]) {
    const stale = registry()
    alter(stale)
    expect(count(stale)).toBe(0)
  }
})

it('matches provider and instance approval receipts to the exact local selection', () => {
  const { actions } = consoleDiscovery(registry(), true)
  const action = (name: string) => actions.find((a) => a.capability.id === name)!
  const activate = action('provider.activate')
  const plan = { ...selected, revision: 3, provider_id: 'p', protocol: 'native', command, login }
  const input = { provider_id: 'p' }
  expect(sameSelection(activate, plan, input, undefined, account.id)).toBe(true)
  expect(sameSelection(activate, plan, {}, plan, account.id)).toBe(true)
  for (const change of [
    { provider_id: 'other' }, { account_id: id }, { account_revision: 9 }, { revision: 4 }, { login: command },
  ]) {
    expect(sameSelection(activate, { ...plan, ...change }, {}, plan, account.id)).toBe(false)
  }
  const edit = action('instance.save')
  const next = { account_id: account.id, name: 'Example', id: null }
  const prepare = { ...selected, next }
  const saved = { ...prepare, instance, command: instance.command }
  expect(sameSelection(edit, prepare, next, undefined)).toBe(true)
  expect(sameSelection(edit, saved, {}, prepare)).toBe(true)
  expect(sameSelection(edit, { ...saved, command: login }, {}, prepare)).toBe(false)
  expect(sameSelection(edit, { ...saved, instance: { ...instance, account_id: id } }, {}, prepare)).toBe(false)
})
