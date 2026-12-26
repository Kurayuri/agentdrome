// @vitest-environment jsdom
import { act, cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import type { Provider } from '../src/Accounts'
import type { Action, Fields } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'
import { LocalProxy } from '../src/LocalProxy'
import { validStatus, type Evidence, type Status } from '../src/proxy/routes'

const app = 'codex'
const key = {
  app,
  name: '开发账号',
  custody: 'local',
  id: 'account',
  kind: 'api_key',
  status: 'ready',
  nodes: [],
}
const adapter = { id: 'gateway', version: '0.2.0', digest: null }
const provider = (i: number): Provider => ({
  id: '10000000-0000-4000-a000-' + String(i).padStart(12, '0'),
  revision: i,
  name: '服务 ' + i,
  account_id: key.id,
  model: 'example-model',
  app,
  base_url: 'https://service-' + i + '.invalid/v1',
  protocol: 'chat',
  custody: 'local',
  assigned: false,
})
const route = (i: number) => {
  const { id, revision, name, account_id, model, base_url, protocol } = provider(i)
  return {
    provider_id: id,
    provider_revision: revision,
    name,
    account_id,
    account_revision: 23,
    model,
    base_url,
    protocol,
    app,
    adapter,
    generation: 'ignored-generation',
  }
}
const selector = { id: 'routing-weighted', version: '0.2.0', digest: 'f'.repeat(64) }
const routing = {
  weight: 10,
  allow_retry: true,
  selector,
  alternatives: [
    { weight: 5, route: route(2) },
    { weight: 20, route: route(3) },
  ],
}
const active: Status = { app, ready: true, enabled: true, route: { ...route(1), routing }, message: '' }
const disabled: Status = { app, ready: false, enabled: false, route: null, message: '' }
const items = [
  provider(1),
  provider(2),
  provider(3),
  { ...provider(4), model: 'different' },
  { ...provider(5), protocol: 'anthropic' },
  { ...provider(6), assigned: true },
  { ...provider(7), app: 'agy' },
  { ...provider(8), account_id: 'removed' },
]

type Options = {
  result?: Status
  providers?: Provider[]
  write?: boolean
  legacy?: boolean
  binding?: string
  call?: (id: string, input: Fields) => unknown
}
async function show({
  result = active,
  providers = items,
  write = true,
  legacy = false,
  binding = 'routing-weighted',
  call,
}: Options = {}) {
  const launch = vi.fn()
  const read = vi.fn(async (_node: string, action: Action, input: Fields) =>
    action.capability.id === 'proxy.status' ? result : call?.(action.capability.id, input),
  )
  const capability = (id: string, plugin = 'proxy', effect = 'read') => ({
    plugin,
    app,
    instance: 'default',
    capability: {
      id,
      effect,
      input_schema: {
        properties: legacy ? {} : { alternatives: {}, weight: {}, allow_retry: {} },
      },
    },
  })
  const plugin = (id: string, apps = [app], enabled = true) => ({
    enabled,
    status: 'ready',
    manifest: {
      apps,
      id,
      name: id,
      version: '0.2.0',
      instances: ['default'],
      protocol: 1,
      capabilities: [{ id: 'routing.select', visibility: 'private', effect: 'read', version: 1 }],
    },
  })
  const dashboard = {
    local: { id: 'local' },
    api: { read },
    launch,
    snapshot: {
      node: { id: 'local', online: true },
      plugins: [
        plugin('routing-fixed'),
        plugin('routing-weighted'),
        plugin('only-agy', ['agy']),
        plugin('inactive', [app], false),
      ],
      bindings: [{ app, instance: 'default', capability: 'routing.select', plugin: binding }],
    },
    actions: [
      capability('proxy.status'),
      ...(write ? [capability('proxy.configure', 'proxy', 'write')] : []),
      ...(legacy ? [] : [capability('routing.compare', 'routing-fixed'), capability('proxy.history')]),
    ],
  } as unknown as Dashboard
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <Workspace.Provider value={dashboard}>
        <LocalProxy people={[key]} items={providers} />
      </Workspace.Provider>
    </QueryClientProvider>,
  )
  const group = within(await screen.findByRole('region', { name: 'Codex 本机代理' }))
  const field = (name: string) => group.getByLabelText(name) as HTMLInputElement
  const button = (name: string) => group.getByRole('button', { name }) as HTMLButtonElement
  return { client, group, field, button, launch, read, user: userEvent.setup() }
}
afterEach(cleanup)

it('preloads pinned weights and retry consent, reorders candidates and previews the complete draft', async () => {
  const { group, field, button, launch, user, read } = await show()
  expect(group.getByText(/权重、额度与会话粘性/)).toBeDefined()
  expect(group.getByText(/内容摘要/).textContent).toContain(selector.digest)
  expect(group.queryByText(/ignored-generation/)).toBeNull()
  expect(field('Codex 主供应商 权重').value).toBe('10')
  expect(field('Codex 备选 1 权重').value).toBe('5')
  expect(field('允许安全重试').checked).toBe(true)
  expect(button('预览更新').disabled).toBe(true)
  await user.click(button('下移备选 1'))
  expect(field('Codex 备选 1').value).toBe(provider(3).id)
  expect(field('Codex 备选 1 权重').value).toBe('20')
  expect(button('添加备选').disabled).toBe(true)
  const weight = field('Codex 主供应商 权重')
  for (const invalid of ['0', '1001', '1.5']) {
    await user.clear(weight)
    await user.type(weight, invalid)
    expect(button('预览更新').disabled).toBe(true)
  }
  await user.clear(weight)
  await user.type(weight, '1000')
  expect(read).toHaveBeenCalledTimes(1)
  expect(launch).not.toHaveBeenCalled()
  await user.click(button('预览更新'))
  expect(launch.mock.calls[0][0]).toMatchObject({
    action: { app, capability: { id: 'proxy.configure' } },
    fixed: true,
  })
  expect(launch.mock.calls[0][0].input).toEqual({
    enabled: true,
    provider_id: provider(1).id,
    weight: 1000,
    allow_retry: true,
    alternatives: [
      { provider_id: provider(3).id, weight: 20 },
      { provider_id: provider(2).id, weight: 5 },
    ],
  })
})

it('filters by protocol, exact model and authorization, caps the list and blocks duplicates', async () => {
  const { field, button, user, launch } = await show({
    result: disabled,
    providers: [...items, ...Array.from({ length: 6 }, (_, i) => provider(i + 9))],
  })
  await user.selectOptions(field('Codex 代理供应商'), provider(1).id)
  for (let i = 1; i <= 7; i++) {
    await user.click(button('添加备选'))
    expect(button('预览启用').disabled).toBe(true)
    const picker = field('Codex 备选 ' + i)
    const options = Array.from(picker.querySelectorAll('option')).map((o) => o.value)
    expect(options).toEqual(['', ...[2, 3, 9, 10, 11, 12, 13, 14].slice(i - 1).map((n) => provider(n).id)])
    await user.selectOptions(picker, options[1])
  }
  expect(button('添加备选').disabled).toBe(true)
  expect(field('允许安全重试').checked).toBe(false)
  await user.click(button('预览启用'))
  expect(launch.mock.calls[0][0].input.alternatives).toHaveLength(7)
})

it('requires explicit removal of stale alternatives and turning off retry before going fixed', async () => {
  const { field, group, button, user, launch } = await show({
    result: { ...active, ready: false },
    providers: items.filter((p) => p.id !== provider(2).id),
  })
  expect(group.getByRole('alert').textContent).toContain('已失效')
  expect(button('预览更新').disabled).toBe(true)
  await user.click(button('移除备选 1'))
  expect(button('预览更新').disabled).toBe(false)
  await user.selectOptions(field('Codex 代理供应商'), provider(4).id)
  expect(button('预览更新').disabled).toBe(true)
  expect(field('Codex 备选 1').value).toBe(provider(3).id)
  await user.click(button('移除备选 1'))
  expect(button('预览更新').disabled).toBe(true)
  expect(group.getByText(/确认更新将改为固定供应商/)).toBeDefined()
  await user.click(field('允许安全重试'))
  await user.click(button('预览更新'))
  expect(launch.mock.calls[0][0].input).toEqual({
    enabled: true,
    provider_id: provider(4).id,
    weight: 1,
    alternatives: [],
    allow_retry: false,
  })
})

it('can explicitly re-pin a changed selector and binds only enabled default-instance implementations through preview', async () => {
  const { group, field, button, user, launch } = await show({ result: { ...active, ready: false } })
  expect(button('预览更新').disabled).toBe(false)
  await user.click(group.getByText(/应用策略绑定/))
  const picker = field('Codex 路由策略')
  expect(Array.from(picker.querySelectorAll('option')).map((o) => o.value)).toEqual([
    '',
    'routing-fixed',
    'routing-weighted',
  ])
  await user.selectOptions(picker, 'routing-weighted')
  expect(button('预览切换策略').disabled).toBe(true)
  await user.selectOptions(picker, 'routing-fixed')
  await user.click(button('预览切换策略'))
  expect(launch.mock.calls[0][0]).toMatchObject({
    action: { app: '', plugin: '', capability: { id: 'plugin.bind', effect: 'write' } },
    fixed: true,
    input: { app, instance: 'default', capability: 'routing.select', plugin: 'routing-fixed' },
  })
})

it('refuses to flatten an existing routing configuration on older write capabilities', async () => {
  const { group, button, launch, user } = await show({ legacy: true })
  expect(group.queryByRole('combobox')).toBeNull()
  expect(group.getByRole('alert').textContent).toContain('无法保留')
  await user.click(button('预览停用'))
  expect(launch.mock.calls[0][0].input).toEqual({ enabled: false })
})

function signal(i: number, props: Partial<Evidence> = {}): Evidence {
  return {
    provider_id: provider(i).id,
    provider_revision: i,
    health: 'healthy',
    failures: 0,
    quota_at: null,
    quota_percent: null,
    last_failure_at: null,
    blocked_until: null,
    ...props,
  }
}

function plan(policy: string, picks: number[], skipped: number[]) {
  const entry = (i: number) => ({ id: provider(i).id, revision: i, reason: 'healthy_order' })
  return {
    policy,
    version: 1,
    reason: 'healthy_order',
    decision: 'send',
    candidates: picks.map(entry),
    excluded: skipped.map(entry),
  }
}

it('compares only compact revision-bound evidence on demand, never zero-fills unknown quota', async () => {
  const now = Math.floor(Date.now() / 1000)
  const candidates = [
    signal(1, {
      failures: 3,
      last_failure_at: now - 5,
      blocked_until: now + 55,
      quota_percent: 0,
      quota_at: now - 301,
    }),
    signal(2, { quota_percent: 0, quota_at: now - 3 }),
    signal(3, { provider_revision: 2, health: 'unhealthy', quota_percent: 12, quota_at: now - 1 }),
  ]
  const result = { ...active, candidates }
  const { group, button, field, user, read } = await show({
    result,
    write: false,
    call: () => ({
      version: 1,
      network: false,
      policies: [plan('fixed', [1], [2, 3]), plan('ordered', [2, 3], [1]), plan('weighted', [3], [1, 2])],
    }),
  })
  expect(group.queryByText('预览更新')).toBeNull()
  expect(group.getByText(/熔断至/)).toBeDefined()
  expect(group.getByText(/剩余 0%/)).toBeDefined()
  expect(group.getByText('健康状态与额度未知')).toBeDefined()
  expect(read).toHaveBeenCalledTimes(1)
  await user.click(button('离线比较策略'))
  await group.findByText('固定供应商 · 服务 1')
  expect(group.getByText('健康顺序与熔断 · 服务 2')).toBeDefined()
  expect(group.getByText('权重、额度与会话粘性 · 服务 3')).toBeDefined()
  const [node, action, input] = read.mock.calls[1]
  expect(node).toBe('local')
  expect(action).toMatchObject({ plugin: 'routing-fixed', app, capability: { id: 'routing.compare' } })
  expect(input).toEqual({
    version: 1,
    fixed: provider(1).id,
    allow_retry: true,
    protocol: 'chat',
    model: 'example-model',
    now: expect.any(Number),
    authorized: [1, 2, 3].map((i) => ({ id: provider(i).id, revision: i })),
    candidates: [1, 2, 3].map((i) => ({
      id: provider(i).id,
      revision: i,
      protocol: 'chat',
      model: 'example-model',
      health: i === 3 ? 'unknown' : 'healthy',
      weight: [10, 5, 20][i - 1],
      failures: i === 1 ? 3 : 0,
      last_failure_at: i === 1 ? now - 5 : null,
      quota_percent: i === 2 ? 0 : null,
    })),
  })
  await user.click(field('模拟固定会话'))
  expect(group.queryByText('固定供应商 · 服务 1')).toBeNull()
  await user.click(button('离线比较策略'))
  await group.findByText('固定供应商 · 服务 1')
  expect(read.mock.calls[2][2].session_hash).toBe('0'.repeat(64))
})

it('does not render fabricated picks, unexpected reasons or stale results after an edit', async () => {
  const { user, group, button, field } = await show({
    call: () => ({
      version: 1,
      network: false,
      policies: [
        plan('fixed', [1], [2, 3]),
        plan('ordered', [1, 1, 3], []),
        { ...plan('weighted', [3], [1, 2]), reason: 'untrusted' },
      ],
    }),
  })
  await user.click(button('离线比较策略'))
  expect((await group.findByRole('alert')).textContent).toContain('无法核对')
  expect(document.body.textContent).not.toContain('untrusted')
  expect(group.queryByText('固定供应商 · 服务 1')).toBeNull()
  await user.clear(field('Codex 主供应商 权重'))
  expect(group.queryByRole('alert')).toBeNull()
})

it('loads scoped redacted history on demand, pages and suppresses unexpected stored fields', async () => {
  const request = '0bdeace0-05b3-49b1-97be-c245a6e6844e'
  const entry = {
    at: 1000,
    finished_at: null,
    attempt_number: 2,
    request_id: request,
    policy: 'weighted',
    provider_id: provider(2).id,
    provider_revision: 2,
    reason: 'session_weight',
    outcome: 'pending',
    body: 'unexpected-prompt',
    secret: 'unexpected-key',
    session_hash: 'unexpected-session',
  }
  const { button, user, group, read, client } = await show({
    result: disabled,
    call: (_id, { offset }) =>
      offset
        ? {
            items: [{ ...entry, provider_revision: 99, outcome: 'unknown', reason: entry.body }],
            has_more: false,
            next_offset: null,
          }
        : { items: [entry], has_more: true, next_offset: 25 },
  })
  expect(read).toHaveBeenCalledTimes(1)
  await user.click(button('查看路由记录'))
  expect(await group.findByText(/服务 2 · v2 · 进行中/)).toBeDefined()
  expect(group.getByText('请求 0bdeace0 · 第 2 次尝试')).toBeDefined()
  expect(read.mock.calls[1][1]).toMatchObject({ app, capability: { id: 'proxy.history' } })
  expect(read.mock.calls[1][2]).toEqual({ offset: 0, limit: 25 })
  await user.click(button('下一页'))
  await group.findByText('10000000 · v99 · 结果未知')
  expect(read.mock.calls[2][2]).toEqual({ offset: 25, limit: 25 })
  expect(button('下一页').disabled).toBe(true)
  expect(document.body.textContent).not.toContain(request)
  expect(document.body.textContent).not.toContain('unexpected-')
  expect(JSON.stringify(client.getQueriesData({ queryKey: ['read'] }))).not.toContain('unexpected-')
  await user.click(button('上一页'))
  await group.findByText(/服务 2 · v2 · 进行中/)
})

it('requires explicit retry removal when an existing weighted configuration is rebound to fixed', async () => {
  const { field, button, launch, user } = await show({
    result: { ...active, ready: false },
    binding: 'routing-fixed',
  })
  const consent = field('允许安全重试')
  expect(consent.checked).toBe(true)
  expect(button('预览更新').disabled).toBe(true)
  await user.click(consent)
  expect(consent.disabled).toBe(true)
  await user.click(button('预览更新'))
  expect(launch.mock.calls[0][0].input).toMatchObject({
    allow_retry: false,
    weight: 10,
    alternatives: [
      { provider_id: provider(2).id, weight: 5 },
      { provider_id: provider(3).id, weight: 20 },
    ],
  })
})

it('keeps a draft through a health refresh and switches to a newly confirmed generation', async () => {
  const { field, user, client, button } = await show()
  await user.clear(field('Codex 备选 1 权重'))
  await user.type(field('Codex 备选 1 权重'), '31')
  const query = ['read', 'local', 'proxy', 'proxy.status', app, 'default', {}]
  await act(async () => {
    client.setQueryData(query, { ...active, candidates: [signal(1, { failures: 2 })] })
  })
  await screen.findByText(/连续失败 2 次/)
  expect(field('Codex 备选 1 权重').value).toBe('31')
  await act(async () => {
    client.setQueryData(query, { ...active, route: { ...route(1), generation: 'new-generation' } })
  })
  await screen.findByText('固定供应商 · 不重试')
  expect(screen.queryByLabelText('Codex 备选 1 权重')).toBeNull()
  expect(button('预览更新').disabled).toBe(true)
})

it('rejects invalid pinned candidate sets before allowing configuration or comparison', () => {
  const entry = { weight: 10, route: route(2) }
  for (const alternatives of [
    [],
    [entry, entry],
    [entry, { ...entry, route: route(1) }],
    [{ ...entry, weight: 0 }],
    [{ ...entry, weight: 1001 }],
    [{ ...entry, route: { ...entry.route, app: 'agy' } }],
    [{ ...entry, route: { ...entry.route, model: 'other' } }],
    [{ ...entry, route: { ...entry.route, adapter: { ...adapter, id: 'other' } } }],
    [{ ...entry, route: { ...entry.route, routing } }],
    Array.from({ length: 8 }, (_, i) => ({ weight: 1, route: route(i + 2) })),
  ]) {
    expect(
      validStatus({ ...active, route: { ...route(1), routing: { ...routing, alternatives } } }, app),
    ).toBe(false)
  }
})
