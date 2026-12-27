// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { Workspace, type Dashboard } from '../src/dashboard'
import { visible, type Action, type Capability } from '../src/contracts'
import { AssignmentPanel } from '../src/AssignmentPanel'

const center = { id: 'center', role: 'hub' }
const worker = { id: 'n1', role: 'node', name: 'Laptop', online: false }
const available = {
  name: 'Alpha',
  account_id: 'a1',
  app: 'codex',
  can_grant: true,
  can_revoke: true,
  providers: [{ id: 'p1', name: 'Example', model: 'demo' }],
  revision: 3,
  nodes: [{ id: 'n1', status: 'expiring', expires_at: 2000000000 }],
}

function setup(remote = false, canGrant = true) {
  const launch = vi.fn()
  const read = vi.fn(async (_node: string, action: Action) => {
    if (action.capability.id === 'account.topology')
      return {
        accounts: [{ ...available, can_grant: canGrant }],
        expiring: 1,
        expired: 0,
        providers_available: canGrant,
      }
    if (action.capability.id === 'assignment.history')
      return { entries: [{ id: 1, account_id: 'a1', at: 10, node: 'n1', revision: 3, event: 'renew' }] }
    throw new Error('unexpected read')
  })
  const dashboard = {
    local: remote ? worker : center,
    actions: ['account.topology', 'account.assign', 'assignment.history'].map((id) => ({
      plugin: 'accounts',
      app: '',
      instance: 'default',
      capability: { id, effect: id === 'account.assign' ? 'write' : 'read' },
    })),
    nodes: [center, worker],
    launch,
    api: { read },
    snapshot: { node: center },
  } as unknown as Dashboard
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Workspace.Provider value={dashboard}>
        <AssignmentPanel />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user: userEvent.setup(), launch, read }
}

afterEach(cleanup)

it('shows the expiry notice and sends an explicit local grant preview only', async () => {
  const { user, read, launch } = setup()
  await screen.findByText(/未来 7 天内到期 1 项/)
  await screen.findByText('Example · demo')
  await user.click(screen.getByText('批量分配'))
  await user.click(screen.getByLabelText(/Alpha · 1 个供应商/))
  await user.click(screen.getByLabelText(/Laptop · 离线/))
  const deadline = '2090-03-01T11:30'
  await user.type(screen.getByLabelText(/到期时间（浏览器本地时间）/), deadline)
  await user.click(screen.getByText('核对分配'))
  expect(launch.mock.calls[0][0]).toEqual(
    expect.objectContaining({
      fixed: true,
      input: { action: 'grant', ids: ['a1'], nodes: ['n1'], expires_at: Date.parse(deadline) / 1000 },
    }),
  )
  expect(read.mock.calls.map(([, a]) => a.capability.id)).toEqual(['account.topology'])
})

it('keeps revocation and audit usable if the provider directory is unavailable', async () => {
  const { user, launch } = setup(false, false)
  await screen.findByText(/供应商目录不可用/)
  expect(screen.queryByText('批量分配')).toBeNull()
  await user.click(screen.getByText('批量撤权'))
  await user.click(screen.getByLabelText(/Alpha · 1 个供应商/))
  await user.click(screen.getByLabelText(/Laptop · 离线/))
  await user.click(screen.getByText('核对撤权'))
  expect(launch.mock.calls[0][0].input).toEqual({ action: 'revoke', ids: ['a1'], nodes: ['n1'] })
  await user.click(screen.getByText('授权审计'))
  await screen.findByText('调整期限')
})

it('hides local grants on peers and supports role hints without breaking old manifests', () => {
  const { read } = setup(true)
  expect(read).not.toHaveBeenCalled()
  expect(screen.queryByText('中心授权')).toBeNull()
  const cap = { visibility: 'local', input_schema: { 'x-host-roles': ['hub'] } } as Capability
  expect(visible(cap, true, 'node')).toBe(false)
  expect(visible(cap, false, 'hub')).toBe(false)
  expect(visible(cap, true, 'hub')).toBe(true)
  expect(visible({ ...cap, input_schema: {} }, true, 'node')).toBe(true)
})
