// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { Workspace, type Dashboard } from '../src/dashboard'
import type { Action } from '../src/contracts'
import { AccountTools } from '../src/AccountTools'
import { readFields } from '../src/fields'

const account = {
  name: 'native',
  id: 'one',
  app: 'codex',
  kind: 'native',
  custody: 'local',
  status: 'login_required',
  nodes: [],
}
const apiAccount = { ...account, id: 'two', name: 'api', kind: 'api_key' }
const accounts = [account, apiAccount, { ...account, app: 'agy', id: 'three' }]
const instance = {
  name: 'Review',
  id: '11111111-1111-4111-8111-111111111111',
  account_id: 'one',
  project: '/project',
  args: ['--no-alt-screen'],
  command: 'agentdrome launch codex --instance 11111111-1111-4111-8111-111111111111',
  status: 'configured',
}

function testTools(ambiguous = false) {
  const launch = vi.fn()
  const read = vi.fn(async (_node: string, action: Action) => {
    if (action.capability.id === 'instance.list') return { instances: [instance] }
    if (action.capability.id === 'account.suggest')
      return {
        automatic: false,
        network: false,
        scope: 'advice',
        message: 'read only',
        recommended_account_id: 'one',
        candidates: [
          {
            name: 'sample',
            account_id: 'one',
            status: 'ready',
            eligible: true,
            verified: true,
            remaining_percent: 74,
          },
        ],
      }
    throw new Error('unexpected automatic read')
  })
  const policy = {
    plugin: 'account-threshold',
    app: 'codex',
    instance: 'default',
    capability: { id: 'account.suggest', title: '按额度建议', effect: 'read' },
  }
  const dashboard = {
    launch,
    api: { read },
    snapshot: { node: { id: 'home', online: true } },
    conflicts: ambiguous ? [[policy]] : [],
    actions: [
      ...['instance.list', 'instance.save', 'instance.remove', 'account.check', 'account.login'].map(
        (id) => ({
          plugin: 'example',
          app: 'codex',
          instance: 'default',
          capability: { id, effect: ['instance.save', 'instance.remove'].includes(id) ? 'write' : 'read' },
        }),
      ),
      ...(ambiguous ? [] : [policy]),
    ],
  } as unknown as Dashboard
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Workspace.Provider value={dashboard}>
        <AccountTools people={accounts} visible={accounts} />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  return { user: userEvent.setup(), read, launch }
}

afterEach(cleanup)

it('uses explicit batch selection and only offers local native accounts for a managed instance', async () => {
  const { user, read, launch } = testTools()
  expect(read).not.toHaveBeenCalled()
  await user.click(screen.getByText('批量检查'))
  await user.click(screen.getByText('全选'))
  await user.click(screen.getByText('检查已选 2 个'))
  expect(launch.mock.calls[0][0].input).toEqual({ ids: ['one', 'two'] })
  await user.click(screen.getByText('受管实例'))
  await screen.findByText(instance.command)
  await user.click(screen.getByText('编辑实例'))
  expect(launch.mock.calls[1][0].input).toEqual(instance)
  expect(launch.mock.calls[1][0].options.account_id).toEqual([{ label: 'native · one', value: 'one' }])
  await user.click(screen.getByText('删除实例'))
  expect(launch.mock.calls[2][0].input).toEqual({ id: instance.id })
})

it('reads recommendations only on request, without switching accounts', async () => {
  const { user, read, launch } = testTools()
  await user.click(screen.getByText('选择建议'))
  expect(read).not.toHaveBeenCalled()
  await user.click(screen.getByText('读取本机建议'))
  await screen.findByText('建议优先考虑')
  expect(read).toHaveBeenCalledWith(
    'home',
    expect.objectContaining({ plugin: 'account-threshold' }),
    { ids: ['one'], min_remaining: 20, max_age_seconds: 3600 },
    expect.anything(),
  )
  expect(launch).not.toHaveBeenCalled()
  await user.clear(screen.getByLabelText('最低剩余百分比'))
  expect(screen.queryByText('建议优先考虑')).toBeNull()
})

it('shows an application binding conflict without choosing a fallback', async () => {
  const { user, read } = testTools(true)
  await user.click(screen.getByText('选择建议'))
  expect(screen.getByText('插件与绑定')).toBeTruthy()
  expect(read).not.toHaveBeenCalled()
})

it('explicitly clears groups and normalizes tags and individual launch arguments', () => {
  const fields = new FormData()
  fields.set('group', '')
  fields.set('tags', 'one, two，three')
  fields.set('args', '--model\ndemo,--no-alt-screen')
  const array = { type: 'array', items: { type: 'string' } }
  expect(readFields({ properties: { group: { type: 'string' }, tags: array, args: array } }, fields)).toEqual(
    {
      group: '',
      tags: ['one', 'two', 'three'],
      args: ['--model', 'demo', '--no-alt-screen'],
    },
  )
})
