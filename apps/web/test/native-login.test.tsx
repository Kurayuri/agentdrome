// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { ActionDialog } from '../src/ActionDialog'
import type { Action } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'

const selection = { account_id: '11111111-1111-4111-8111-111111111111', account_revision: 4 }
const managed = { ...selection, app: 'codex', scope: 'managed_cli', instance: 'default' }
const verified = {
  ...managed,
  status: 'verified',
  login_status: 'authenticated',
  verified: true,
  message: '当前工作区匹配。',
}

async function open({ app = 'codex', current = false, remote = false, old = false } = {}) {
  const action = (id: string) =>
    ({
      app,
      instance: 'default',
      plugin: app,
      capability: {
        id, effect: 'read', version: 1, visibility: id === 'account.verify' ? 'local' : 'public',
        title: '官方登录指引', resource: 'account', presentation: '', description: '', input_schema: {
          properties: { account_id: { type: 'string' }, account_revision: { type: 'integer' } },
        }, output_schema: {},
      },
    }) as Action
  const login = action('account.login')
  const verify = action('account.verify')
  const data = {
    app,
    status: 'action_required',
    command: current
      ? 'codex login'
      : 'agentdrome launch ' + app + ' --account ' + selection.account_id + (app === 'agy' ? '' : ' -- login'),
    message: '仅在官方客户端授权。',
    ...(current ? { scope: 'current_login' } : { ...selection, scope: 'managed_cli' }),
  }
  const invoke = vi.fn().mockResolvedValue({ status: 'ok', result: data })
  const read = vi.fn()
  const node = { id: 'n', name: 'demo', online: true }
  const dashboard = {
    local: remote ? { id: 'other' } : node,
    snapshot: { node },
    actions: old ? [login] : [login, verify],
    api: { invoke, read },
  } as unknown as Dashboard
  const input = current ? undefined : { account_id: selection.account_id }
  render(
    <QueryClientProvider client={new QueryClient()}>
      <Workspace.Provider value={dashboard}>
        <ActionDialog request={{ action: login, fixed: true, input }} onClose={vi.fn()} />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  const user = userEvent.setup()
  await user.click(screen.getByText('查询'))
  await screen.findByText(data.command)
  expect(invoke).toHaveBeenCalledWith('n', login, input ?? {})
  expect(read).not.toHaveBeenCalled()
  return { read, invoke, verify, user }
}

afterEach(cleanup)

it('requires explicit completion with the same account and revision and supports manual re-login', async () => {
  const { user, read, invoke, verify } = await open()
  read
    .mockResolvedValueOnce({
      ...managed,
      status: 'auth_expired',
      login_status: 'signed_out',
      verified: false,
      message: '请重新授权。',
    })
    .mockResolvedValueOnce(verified)
  await user.click(screen.getByText('我已完成，核实登录'))
  expect(read).toHaveBeenCalledWith('n', verify, selection, expect.anything())
  await screen.findByText('请重新授权。')
  expect(screen.queryByText('已验证')).toBeNull()
  await user.click(screen.getByText('我已重新登录，再次核实'))
  await screen.findByText('已验证')
  expect(screen.getByText('已登录')).toBeTruthy()
  expect(screen.queryByText('请重新授权。')).toBeNull()
  expect(invoke).toHaveBeenCalledTimes(1)
})

it('reports the current client login independently of any managed account', async () => {
  const { user, read, verify } = await open({ current: true })
  read.mockResolvedValue({
    app: 'codex',
    instance: 'default',
    scope: 'current_login',
    verified: false,
    login_status: 'authenticated',
    status: 'authenticated',
    message: '默认登录可用。',
  })
  await user.click(screen.getByText('我已完成，核实登录'))
  expect(read).toHaveBeenCalledWith('n', verify, {}, expect.anything())
  await screen.findByText('已登录')
  expect(screen.queryByText('已验证')).toBeNull()
})

it('withholds the success label when AGY cannot prove a selected profile', async () => {
  const { user, read } = await open({ app: 'agy' })
  read.mockResolvedValue({
    ...managed,
    app: 'agy',
    verified: false,
    login_status: 'authenticated',
    status: 'unverified',
    message: '共享系统钥匙串。',
  })
  await user.click(screen.getByText('我已完成，核实登录'))
  await screen.findByText('未能核实')
  expect(screen.getByText('已登录')).toBeTruthy()
  expect(screen.queryByText('已验证')).toBeNull()
})

it.each([{ account_id: 'different' }, { account_revision: 5 }, { scope: 'current_login' }])(
  'rejects a mismatched proof %s',
  async (change) => {
    const { user, read } = await open()
    read.mockResolvedValue({ ...verified, ...change })
    await user.click(screen.getByText('我已完成，核实登录'))
    await screen.findByText(/无法对应本次登录/)
    expect(screen.queryByText('已验证')).toBeNull()
  },
)

it.each([{ remote: true }, { old: true }])(
  'keeps the guide without an unavailable local check %s',
  async (options) => {
    await open(options)
    expect(screen.queryByText('我已完成，核实登录')).toBeNull()
  },
)
