// @vitest-environment jsdom
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { Accounts } from '../src/Accounts'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import { discover, type Capability, type Plugin, type Request, type Snapshot } from '../src/contracts'
import { Workspace } from '../src/dashboard'

const home = { id: 'local', name: 'Local', role: 'standalone', online: true, last_seen: 1 } as const
const managed = '11111111-1111-4111-8111-111111111111'
const empty = { type: 'object', additionalProperties: false, properties: {} }

function capability(id: string, local = false, scoped = false): Capability {
  return {
    id, version: 1, visibility: local ? 'local' : 'public', effect: 'read',
    title: id, description: '', resource: 'account', presentation: '', output_schema: {},
    input_schema: scoped ? {
      ...empty, properties: { account_id: { type: 'string' }, account_revision: { type: 'integer' } },
    } : empty,
  }
}

function plugin(id: string, app: string, capabilities: Capability[]): Plugin {
  return {
    enabled: true, status: 'ready', builtin: true,
    manifest: { id, name: id, description: '', protocol: 1, version: '1.0',
      apps: app ? [app] : [], instances: ['default'], permissions: [], requires: [], capabilities },
  }
}

const modal = () => within(screen.getByRole('dialog'))
const action = (name: string) => modal().getByRole('button', { name })

function open(app: 'codex' | 'agy', {
  desktop = false, remote = false, legacy = false, revision = 4, status = 'authenticated',
  login: command, mismatch = false, configured,
}: {
  desktop?: boolean; remote?: boolean; legacy?: boolean; revision?: number
  status?: string; login?: string; mismatch?: boolean; configured?: boolean
} = {}) {
  const owner = app === 'codex' ? 'codex' : 'antigravity'
  const snapshot: Snapshot = {
    supports_expected_plugin: !legacy, node: remote ? { ...home, id: 'peer', role: 'node' } : home,
    nodes: [], bindings: [],
    plugins: [plugin(owner, app, [
      capability('account.status', desktop, !desktop),
      capability('account.login', desktop, !desktop),
      capability('account.verify', true, !desktop),
    ]), plugin('accounts', '', [capability('account.list')])],
  }
  const item = { app, id: managed, revision, name: 'Synthetic', kind: 'native', status: 'ready',
    custody: 'local', nodes: [] }
  const calls: { capability: string; node: string; input: Record<string, unknown>; expected_plugin?: string }[] = []
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const api = apiClient('test', vi.fn())
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    const selected = !!body.input.account_id
    const result = {
      'account.list': { accounts: [item] },
      'account.status': { app, status: calls.some((c) => c.capability === 'account.verify') ? status : 'signed_out',
        instance: 'default', mode: 'native', source: 'cli',
        warnings: app === 'agy' ? ['system_keyring_may_be_shared'] : [] },
      'account.login': { app, status: 'action_required', scope: 'current_login', instance: 'default',
        command: command ?? (app === 'agy' ? 'agy' : 'codex login'), configured,
        message: configured === false ? '请配置客户端并重启节点。' : '请使用本机终端。' },
      'account.verify': {
        app, status: selected && status === 'authenticated' ? 'verified' : status, instance: 'default',
        scope: selected ? 'managed_cli' : 'current_login', verified: selected && status === 'authenticated',
        login_status: status, message: '模拟客户端检查完成。',
        ...(selected && { account_id: managed, account_revision: mismatch ? revision + 1 : revision }),
      },
    }[body.capability as string]
    if (!result) throw new Error('Unexpected request')
    return Response.json({ status: 'ok', result })
  })
  function View({ current }: { current: Snapshot }) {
    const [request, launch] = useState<Request>()
    return (
      <QueryClientProvider client={client}>
        <Workspace.Provider value={{ api, snapshot: current, local: home, nodes: [home],
          ...discover(current, current.node.id === home.id), switchTo: vi.fn(), launch }}>
          <Accounts />
          {request && <ActionDialog request={request} onClose={() => launch(undefined)} />}
        </Workspace.Provider>
      </QueryClientProvider>
    )
  }
  const ui = render(<View current={snapshot} />)
  return { owner, calls, user: userEvent.setup(), snapshot, client,
    rerender: () => ui.rerender(<View current={{ ...snapshot }} />) }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it.each(['agy', 'codex'] as const)('verifies only the local default client on a desktop-only %s adapter', async (app) => {
  const { user, calls, owner, client } = open(app, { desktop: true })
  const row = await screen.findByRole('row', { name: /Synthetic/ })
  expect(within(row).queryByText('登录指引')).toBeNull()
  expect(screen.queryByText('核实受管登录')).toBeNull()
  expect(screen.queryByText('核实默认工作区')).toBeNull()
  const confirmation = await screen.findByText('核实本机登录')
  await user.click(confirmation)
  expect(calls.some((c) => c.capability === 'account.verify')).toBe(false)
  if (app === 'agy') expect(modal().getByText(/系统钥匙串/)).toBeTruthy()
  await user.click(action('开始核实'))
  await modal().findByText(/本机核实时间/)
  expect(modal().getByText('已登录')).toBeTruthy()
  expect(modal().queryByText('已验证')).toBeNull()
  await user.click(action('关闭窗口'))
  await screen.findByText('已登录')
  expect(calls.filter((c) => c.capability === 'account.status')).toHaveLength(2)
  await user.click(screen.getByText('登录指引'))
  await user.click(action('查询'))
  await modal().findByText(app === 'agy' ? 'agy' : 'codex login')
  expect(modal().getByText(/请使用已配置的程序/)).toBeTruthy()
  await user.click(action('我已完成，核实登录'))
  await modal().findByText(/本机核实时间/)
  for (const c of calls) {
    expect(c.node).toBe(home.id)
    expect(c.input).toEqual({})
    if (['account.login', 'account.verify'].includes(c.capability)) expect(c.expected_plugin).toBe(owner)
  }
  expect(calls.filter((c) => c.capability === 'account.verify')).toHaveLength(2)
  expect(client.getQueryCache().getAll().some((q) => q.queryKey.includes('account.verify'))).toBe(false)
})

it.each(['agy', 'codex'] as const)('asks for setup before offering a missing desktop %s client', async app => {
  const { user, calls } = open(app, { desktop: true, configured: false })
  await user.click(await screen.findByText('登录指引'))
  await user.click(action('查询'))
  await modal().findByText('请配置客户端并重启节点。')
  expect(modal().queryByText(app === 'agy' ? 'agy' : 'codex login')).toBeNull()
  expect(modal().queryByText('我已完成，核实登录')).toBeNull()
  expect(calls.some(c => c.capability === 'account.verify')).toBe(false)
})

it('pins managed verification to the account revision, with no login or upstream read', async () => {
  const { user, calls, snapshot, rerender } = open('codex')
  await user.click(await screen.findByText('核实受管登录'))
  expect(modal().getByText(/修订 4/)).toBeTruthy()
  await user.click(action('开始核实'))
  await modal().findByText('已验证')
  expect(calls.filter((c) => c.capability === 'account.verify')).toEqual([{
    node: 'local', app: 'codex', instance: 'default', expected_plugin: 'codex', capability: 'account.verify',
    input: { account_id: managed, account_revision: 4 },
  }])
  expect(calls.every((c) => ['account.verify', 'account.status', 'account.list'].includes(c.capability))).toBe(true)
  snapshot.plugins[0].manifest.version = '2'
  rerender()
  expect(modal().getByText(/账号范围已变化/)).toBeTruthy()
  expect(modal().queryByText('已验证')).toBeNull()
})

it.each([['agy', false], ['codex', true]] as const)(
  'rejects a shared keyring identity claim or mismatched managed revision %s', async (app, mismatch) => {
    const { user, calls } = open(app, { mismatch })
    await user.click(await screen.findByText('核实受管登录'))
    await user.click(action('开始核实'))
    await modal().findByText(/核实结果无法对应/)
    expect(modal().queryByText('已验证')).toBeNull()
    expect(calls.filter((c) => c.capability === 'account.status')).toHaveLength(1)
  },
)

it('never submits a managed selector for an unsupported, missing or untrusted scope', async () => {
  const { calls, snapshot, rerender } = open('agy', { revision: 0 })
  await screen.findByText('Synthetic')
  expect(screen.queryByText('核实受管登录')).toBeNull()
  snapshot.plugins[0].builtin = false
  rerender()
  expect(screen.queryByText('核实本机登录')).toBeNull()
  expect(calls.every((c) => c.capability !== 'account.verify')).toBe(true)
})

it('retains local verification on hosts without expected_plugin support', async () => {
  const { calls, user } = open('codex', { legacy: true })
  await user.click(await screen.findByText('核实本机登录'))
  await user.click(action('开始核实'))
  await modal().findByText('已登录')
  const call = calls.find((c) => c.capability === 'account.verify')
  expect(call?.input).toEqual({})
  expect(call).not.toHaveProperty('expected_plugin')
})

it('keeps local-only capabilities entirely off the remote account page', async () => {
  const { calls } = open('agy', { desktop: true, remote: true })
  await screen.findByText('Synthetic')
  expect(screen.queryByText('登录指引')).toBeNull()
  expect(screen.queryByText('核实本机登录')).toBeNull()
  expect(calls.map((c) => c.capability)).toEqual(['account.list'])
})

it.each(['agy login', 'agy login --other'])('rejects extra arguments on the desktop-only AGY adapter: %s', async (login) => {
  const { user } = open('agy', { desktop: true, login })
  await waitFor(() => expect(screen.getByText('登录指引')).toBeTruthy())
  await user.click(screen.getByText('登录指引'))
  await user.click(action('查询'))
  await modal().findByText(/登录指引与所选目标不一致/)
  expect(document.body.textContent).not.toContain(login)
})
