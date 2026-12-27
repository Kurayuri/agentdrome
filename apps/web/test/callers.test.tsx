// @vitest-environment jsdom
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import type { Provider } from '../src/Accounts'
import { ActionDialog } from '../src/ActionDialog'
import { apiClient } from '../src/api'
import { Callers } from '../src/callers/Callers'
import { eligible, matchesPlan, samePlan } from '../src/callers/policy'
import type { Action, Fields, Host, Request } from '../src/contracts'
import { Workspace } from '../src/dashboard'

const home: Host = { id: 'here', name: 'Studio', role: 'standalone', online: true, last_seen: 1 }
const provider: Provider = {
  id: 'p',
  revision: 3,
  account_id: 'test',
  name: '测试供应商',
  app: 'codex',
  model: 'demo',
  custody: 'local',
  assigned: false,
  protocol: 'responses',
  base_url: 'https://example.invalid',
}
const input = {
  caller: 'worker',
  revision: 0,
  providers: [{ id: 'p', revision: 3 }],
  models: ['demo'],
  concurrency: 2,
  daily_budget: 10,
}
const rule = { ...input, revision: 1, enabled: true }
const result = { app: 'codex', before: null, after: rule }
const save: Action = {
  plugin: 'callers',
  app: 'codex',
  instance: 'default',
  capability: {
    id: 'caller.save',
    title: '保存调用方授权',
    version: 1,
    effect: 'write',
    visibility: 'local',
    resource: 'callers',
    description: '',
    presentation: '',
    output_schema: {},
    input_schema: {
      required: Object.keys(input),
      properties: {
        caller: { type: 'string' },
        revision: { type: 'integer' },
        providers: { type: 'array', items: { type: 'object' } },
        models: { type: 'array', items: { type: 'string' } },
        concurrency: { type: 'integer' },
        daily_budget: { type: 'integer' },
      },
    },
  },
}
const revoke: Action = {
  ...save,
  capability: { ...save.capability, id: 'caller.revoke', title: '撤销调用方授权' },
}
const read = (id: string): Action => ({
  ...save,
  ...(id === 'provider.list' ? { plugin: 'providers', app: '' } : {}),
  capability: { ...save.capability, id, effect: 'read' },
})
const actions = [save, revoke, read('caller.list'), read('caller.audit'), read('provider.list')]

function setup(node = home, available = actions) {
  const calls: Fields[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push(body)
    if (body.capability === 'caller.save')
      return Response.json({
        status: 'preview',
        operation_id: 'once',
        result: { ...result, after: { ...rule, concurrency: 9 } },
      })
    const data =
      body.capability === 'provider.list'
        ? { providers: [provider] }
        : body.capability === 'caller.list'
          ? { callers: [{ ...rule, used: 10, remaining: 0, clock_skew: false, active: 1 }] }
          : {
              entries: [
                {
                  attempt: 'one',
                  at: 123,
                  policy: 'ordered',
                  provider_id: 'p',
                  provider_revision: 3,
                  revision: 1,
                  model: 'demo',
                  reason: 'budget',
                  outcome: 'denied',
                  extra: 'not displayable',
                },
              ],
            }
    return Response.json({ status: 'ok', result: data })
  })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  const api = apiClient('synthetic', vi.fn())
  function Console() {
    const [request, launch] = useState<Request>()
    return (
      <QueryClientProvider client={client}>
        <Workspace.Provider
          value={{
            api,
            local: home,
            nodes: [home],
            actions: available,
            snapshot: { node, nodes: [home], plugins: [], bindings: [] },
            alternatives: [],
            conflicts: [],
            launch,
            switchTo: vi.fn(),
          }}
        >
          <Callers items={[provider]} />
          {request && <ActionDialog request={request} onClose={() => launch(undefined)} />}
        </Workspace.Provider>
      </QueryClientProvider>
    )
  }
  render(<Console />)
  return { calls, user: userEvent.setup() }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('accepts only the requested app, revision, limits, provider versions and exact model names', () => {
  expect(matchesPlan(result, save, input)).toBe(true)
  for (const change of [
    { caller: 'other' },
    { revision: 0 },
    { concurrency: 3 },
    { daily_budget: 11 },
    { enabled: false },
    { models: ['Demo'] },
    { providers: [{ id: 'p', revision: 4 }] },
  ])
    expect(matchesPlan({ ...result, after: { ...rule, ...change } }, save, input)).toBe(false)
  expect(matchesPlan({ ...result, app: 'agy' }, save, input)).toBe(false)
  const off = { ...result, before: rule, after: { ...rule, revision: 2, enabled: false } }
  const target = { caller: 'worker', revision: 1 }
  expect(matchesPlan(off, revoke, target)).toBe(true)
  expect(samePlan(off, structuredClone(off))).toBe(true)
  const changed = { ...off, before: { ...rule, daily_budget: 91 }, after: { ...off.after, daily_budget: 91 } }
  expect(matchesPlan(changed, revoke, target)).toBe(true)
  expect(samePlan(changed, off)).toBe(false)
  expect(matchesPlan({ ...off, after: { ...off.after, models: ['alternate'] } }, revoke, target)).toBe(false)
  expect(matchesPlan(off, revoke, { ...target, revision: 2 })).toBe(false)
})

it('keeps the panel local and excludes assigned, incompatible or remote providers', () => {
  expect(
    eligible(
      [
        provider,
        { ...provider, assigned: true },
        { ...provider, custody: 'hub' },
        { ...provider, protocol: 'native' },
        { ...provider, app: 'agy' },
      ],
      'codex',
    ),
  ).toEqual([provider])
  for (const args of [
    { node: { ...home, id: 'other' }, available: actions },
    { node: home, available: actions.map((a) => ({ ...a, plugin: 'other' })) },
    {
      node: home,
      available: actions.map((a) => ({
        ...a,
        capability: { ...a.capability, visibility: 'public' as const },
      })),
    },
  ]) {
    expect(setup(args.node, args.available).calls).toEqual([])
    expect(screen.queryByText('查看调用方')).toBeNull()
    cleanup()
  }
})

it('loads the audit on demand and shows structured denial reasons and usage', async () => {
  const { calls, user } = setup()
  expect(calls).toEqual([])
  await user.click(screen.getByText('查看调用方'))
  await screen.findByText('今日次数已用完')
  expect(screen.getByText('1 / 2')).toBeTruthy()
  expect(calls).toHaveLength(1)
  await user.click(screen.getByText('路由记录'))
  const audit = within(screen.getByRole('region', { name: '路由记录' }))
  await audit.findByText('未放行')
  expect(audit.getByText('顺序')).toBeTruthy()
  expect(audit.getByText('今日次数已用完')).toBeTruthy()
  expect(audit.queryByText('not displayable')).toBeNull()
  expect(calls[1]).toMatchObject({
    node: 'here',
    app: 'codex',
    capability: 'caller.audit',
    input: { caller: 'worker', limit: 25 },
  })
})

it('submits only public pins and stops if the host returns a different limit', async () => {
  const { user, calls } = setup()
  await user.click(screen.getByText('查看调用方'))
  await user.click(await screen.findByText('新建调用方'))
  const dialog = within(screen.getByRole('dialog'))
  await user.type(dialog.getByLabelText('调用方 ID'), 'worker')
  await user.click(await dialog.findByRole('checkbox', { name: /测试供应商/ }))
  await user.click(dialog.getByText('填入所选供应商的模型'))
  await user.type(dialog.getByLabelText('UTC 每日尝试次数'), '10')
  await user.clear(dialog.getByLabelText('并发上限'))
  await user.type(dialog.getByLabelText('并发上限'), '2')
  await user.click(dialog.getByText('预览操作'))
  await dialog.findByText(/调用方授权与提交的范围或版本不一致/)
  expect(calls.find((c) => c.capability === 'caller.save')?.input).toEqual(input)
  expect(dialog.queryByText('确认执行')).toBeNull()
  expect(calls.some((c) => c.operation_id !== undefined)).toBe(false)
})
