// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { Workspace, type Dashboard } from '../src/dashboard'
import type { Action, Capability } from '../src/contracts'
import { ProviderTools } from '../src/ProviderTools'
import { portable } from '../src/ProviderTransfer'

const preset = { name: 'Alpha', protocol: 'responses', base_url: 'https://example.invalid/v1', app: 'codex' }
const account = { name: 'local user', app: 'codex', custody: 'local', kind: 'api_key', status: 'ready', nodes: [], id: 'u' }
const item = { ...preset, model: 'vendor/m', custody: 'local', assigned: false, account_id: 'u', id: 'p', revision: 2 }

function show() {
  const launch = vi.fn()
  const add = vi.fn()
  const read = vi.fn(async (_node: string, action: Action) => {
    switch (action.capability.id) {
      case 'provider.presets': return { presets: [preset] }
      case 'model.list': return {
        models: [{ provider_id: 'p', provider_name: 'Alpha', app: 'codex', model_id: 'vendor/m',
          name: 'shared', alias: 'shared', protocol: 'responses', capabilities: ['vision'] }],
        groups: [{ name: 'shared', total: 2 }], has_more: false, total: 1,
      }
      case 'provider.history': return { backups: [{ provider: item, at: 1, reason: 'save' }] }
      case 'provider.selection': return { active: null, backups: [{ id: 'b', at: 1, selection_matches: true,
        selection: { before: { provider_id: 'p', revision: 2 }, after: null }, scope: 'managed_cli' }] }
      default: throw new Error('unexpected read')
    }
  })
  const action = (id: string, effect: Capability['effect']) => ({
    plugin: 'test', app: ['provider.rollback', 'provider.selection'].includes(id) ? 'codex' : '',
    instance: 'default', capability: { id, effect },
  })
  const dashboard = {
    snapshot: { node: { id: 'home', online: true } }, api: { read }, launch,
    actions: [
      ...['provider.presets', 'model.list', 'provider.history', 'provider.selection'].map((id) => action(id, 'read')),
      ...['provider.revert', 'provider.rollback', 'provider.copy', 'model.alias'].map((id) => action(id, 'write')),
      ...['model.discover', 'provider.probe'].map((id) => action(id, 'refresh')),
    ],
  } as unknown as Dashboard
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Workspace.Provider value={dashboard}>
        <ProviderTools people={[account]} items={[item]} add={add} />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { launch, read, add, user: userEvent.setup() }
}

afterEach(cleanup)

it('never refreshes a provider automatically or selects a failover from a shared alias', async () => {
  const { user, launch, read } = show()
  expect(read).not.toHaveBeenCalled()
  await user.click(screen.getByText('模型目录'))
  expect((await screen.findByText('2 条同名记录')).textContent).toContain('同名')
  expect((screen.getByText('检查连通性') as HTMLButtonElement).disabled).toBe(true)
  await user.selectOptions(screen.getByLabelText('模型供应商'), 'p')
  const alias = await screen.findByLabelText('Alpha vendor/m 别名')
  expect(read.mock.calls.every(([, a]) => a.capability.id === 'model.list')).toBe(true)
  expect(launch).not.toHaveBeenCalled()
  await user.clear(alias)
  await user.click(screen.getByText('保存别名'))
  expect(launch.mock.calls[0][0].input).toEqual({ provider_id: 'p', model_id: 'vendor/m', alias: '' })
  await user.click(screen.getByText('发现模型'))
  expect(launch.mock.calls[1][0].action.capability.id).toBe('model.discover')
  expect(launch.mock.calls[1][0].input).toEqual({ provider_id: 'p' })
})

it('uses a compatible preset and previews each restore against its own reference', async () => {
  const { user, launch, add } = show()
  await user.click(screen.getByText('预设与复用'))
  await user.click(await screen.findByRole('button', { name: 'Alpha' }))
  expect(add).toHaveBeenCalledWith({ ...preset, account_id: 'u' })
  await user.click(screen.getByText('备份与恢复'))
  await user.click(await screen.findByText('恢复版本'))
  await user.click(await screen.findByText('回滚选择'))
  expect(launch.mock.calls.map(([r]) => [r.action.capability.id, r.input])).toEqual([
    ['provider.revert', { id: 'p', revision: 2 }], ['provider.rollback', { id: 'b' }],
  ])
})

it('rejects credential-bearing fields before sending a preview', () => {
  const row = { ...preset, model: 'vendor/m' }
  const file = { schema: 1, records: [row] }
  expect(portable(file)).toBe(true)
  for (const extra of [{ token: 'x' }, { name: 'sk-x' }, { base_url: 'https://a:b@example.invalid/v1' },
    { base_url: 'https://example.invalid?key=value' }]) {
    expect(portable({ ...file, records: [{ ...row, ...extra }] })).toBe(false)
  }
  expect(portable({ ...file, api_key: 'x' })).toBe(false)
})
