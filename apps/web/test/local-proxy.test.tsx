// @vitest-environment jsdom
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import type { Account, Provider } from '../src/Accounts'
import type { Action } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'
import { ProviderTools } from '../src/ProviderTools'

const key: Account = {
  name: '开发账号',
  app: 'codex',
  custody: 'local',
  id: 'a',
  kind: 'api_key',
  status: 'ready',
  nodes: [],
}
const provider: Provider = {
  name: 'Alpha',
  id: 'p',
  protocol: 'responses',
  app: 'codex',
  custody: 'local',
  account_id: 'a',
  assigned: false,
  model: 'demo',
  revision: 2,
  base_url: 'https://example.invalid/v1',
}
const status = { app: 'codex', enabled: false, ready: false, route: null, message: '已关闭' }
const route = {
  app: 'codex',
  adapter: { id: 'gateway', version: '0.2.0', digest: null },
  name: 'Alpha',
  model: 'demo',
  protocol: 'responses',
  provider_id: 'p',
  provider_revision: 2,
  account_id: 'a',
  account_revision: 4,
  base_url: 'https://example.invalid/v1',
  generation: 'not-a-credential',
}

function show(
  result: unknown = status,
  { remote = false, write = true, revoked = false, online = true } = {},
) {
  const launch = vi.fn()
  const read = vi.fn(async (_node: string, action: Action) => {
    if (action.capability.id !== 'proxy.status') throw new Error('unexpected refresh')
    return action.app === 'agy' ? { ...status, app: 'agy' } : result
  })
  const actions = ['codex', 'agy'].flatMap((app) => [
    { plugin: 'proxy', app, instance: 'default', capability: { id: 'proxy.status', effect: 'read' } },
    ...(write
      ? [
          {
            plugin: 'proxy',
            app,
            instance: 'default',
            capability: { id: 'proxy.configure', effect: 'write' },
          },
        ]
      : []),
  ])
  const dashboard = {
    local: { id: 'home' },
    snapshot: { node: { id: remote ? 'remote' : 'home', online } },
    actions,
    launch,
    api: { read },
  } as unknown as Dashboard
  const items = [
    provider,
    { ...provider, id: 'chat', protocol: 'chat', name: 'Chat service' },
    { ...provider, id: 'external', protocol: 'anthropic', name: 'Messages service' },
    { ...provider, id: 'gemini', protocol: 'gemini', app: 'agy', account_id: 'g', name: 'Gemini service' },
    { ...provider, id: 'central', custody: 'hub', name: '中心专用' },
    { ...provider, id: 'assigned', assigned: true, name: '中心分配' },
    { ...provider, id: 'bad', protocol: 'gemini', name: '错误协议' },
    { ...provider, id: 'native', protocol: 'native', name: '原生账号' },
    { ...provider, id: 'orphan', account_id: 'missing', name: '已移除' },
  ]
  const people = [
    { ...key, status: revoked ? 'unavailable' : 'ready' },
    { ...key, id: 'g', app: 'agy' },
  ]
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Workspace.Provider value={dashboard}>
        <ProviderTools people={people} items={items} />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { launch, read, user: userEvent.setup() }
}

afterEach(cleanup)

it('reads status only on demand and previews one pinned local target', async () => {
  const { launch, read, user } = show()
  expect(read).not.toHaveBeenCalled()
  await user.click(screen.getByText('本机代理'))
  const group = within(await screen.findByRole('region', { name: 'Codex 本机代理' }))
  const candidates = group.getByLabelText('Codex 代理供应商') as HTMLSelectElement
  expect([...candidates.options].map((o) => o.value)).toEqual(['', 'p', 'chat', 'external'])
  const enable = group.getByText('预览启用') as HTMLButtonElement
  expect(enable.disabled).toBe(true)
  await user.selectOptions(candidates, 'chat')
  expect(group.getByText(/agentdrome proxy exec codex/)).toBeDefined()
  expect(launch).not.toHaveBeenCalled()
  await user.click(enable)
  expect(launch.mock.calls[0][0]).toMatchObject({
    action: { app: 'codex', capability: { id: 'proxy.configure' } },
    fixed: true,
    input: { enabled: true, provider_id: 'chat' },
  })
  expect(read.mock.calls.map(([, a]) => a.app).sort()).toEqual(['agy', 'codex'])
  const agy = within(screen.getByRole('region', { name: 'Antigravity 本机代理' }))
  await user.selectOptions(agy.getByLabelText('Antigravity 代理供应商'), 'gemini')
  await user.click(agy.getByText('预览启用'))
  expect(launch.mock.calls[1][0].input).toEqual({ enabled: true, provider_id: 'gemini' })
})

it('can clear an invalidated route without a usable replacement account', async () => {
  const { launch, user } = show({ ...status, enabled: true, route, message: '授权已变更' }, { revoked: true })
  await user.click(screen.getByText('本机代理'))
  const group = within(await screen.findByRole('region', { name: 'Codex 本机代理' }))
  expect(group.queryByRole('combobox')).toBeNull()
  expect(group.queryByText(/launch codex/)).toBeNull()
  await user.click(group.getByText('预览停用'))
  expect(launch.mock.calls[0][0].input).toEqual({ enabled: false })
})

it('displays active routes and launch guidance without offering unauthorized writes', async () => {
  const { launch, user } = show(
    { ...status, enabled: true, ready: true, route, message: '就绪可用' },
    { write: false },
  )
  await user.click(screen.getByText('本机代理'))
  const group = within(await screen.findByRole('region', { name: 'Codex 本机代理' }))
  expect(group.getByText('agentdrome launch codex --proxy')).toBeDefined()
  expect(group.getByText(/开发账号.*v4/)).toBeDefined()
  expect(group.getByText(/gateway v0.2.0/)).toBeDefined()
  expect(group.queryByText(route.generation)).toBeNull()
  expect(group.queryByRole('button')).toBeNull()
  expect(launch).not.toHaveBeenCalled()
})

it('does not read or control a remote or offline proxy', async () => {
  const { read } = show(status, { remote: true })
  expect(screen.queryByText('本机代理')).toBeNull()
  expect(read).not.toHaveBeenCalled()
  cleanup()
  const local = show(status, { online: false })
  await local.user.click(screen.getByText('本机代理'))
  expect(screen.getByRole('alert').textContent).toContain('本机控制台')
  expect(local.read).not.toHaveBeenCalled()
})

it('refuses controls if the returned status belongs to another application', async () => {
  const { user } = show({ ...status, app: 'agy' })
  await user.click(screen.getByText('本机代理'))
  expect((await screen.findByRole('alert')).textContent).toContain('无法核实 Codex')
  expect(screen.queryByLabelText('Codex 代理供应商')).toBeNull()
})
