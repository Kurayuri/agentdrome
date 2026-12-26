// @vitest-environment jsdom
import { useState } from 'react'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, expect, it, vi } from 'vitest'
import { ActionDialog } from '../src/ActionDialog'
import type { Action, Fields, Request } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'
import { LocalProxy } from '../src/LocalProxy'
import { parseFilters, reviewFilters, type Filter } from '../src/proxy/filterPlan'
import type { Status } from '../src/proxy/routes'

const filters: Filter[] = [
  {
    stage: 'request',
    id: 'filter-store',
    version: '0.2.0',
    digest: '1'.repeat(64),
    timeout_ms: 2000,
    on_error: 'stop',
  },
  {
    stage: 'privacy',
    id: 'filter-metadata',
    version: '0.2.0',
    digest: '2'.repeat(64),
    timeout_ms: 2000,
    on_error: 'stop',
  },
  {
    stage: 'event',
    id: 'filter-events',
    version: '0.2.0',
    digest: '3'.repeat(64),
    timeout_ms: 2000,
    on_error: 'stop',
  },
]
const [store, metadata, events] = filters
const refs = filters.map(({ stage, id }) => ({ stage, id }))
const adapter = { id: 'gateway', version: '0.2.0', digest: null }
const app = 'codex'
const account = { app, name: '本机', id: 'a', custody: 'local', kind: 'api_key', status: 'ready', nodes: [] }
const supplier = {
  app,
  id: 'p',
  revision: 1,
  name: 'A',
  account_id: 'a',
  custody: 'local',
  assigned: false,
  model: 'demo',
  protocol: 'chat',
  base_url: 'https://offline.invalid/v1',
}
const route = {
  app,
  provider_id: 'p',
  provider_revision: 1,
  account_id: 'a',
  account_revision: 1,
  name: 'A',
  model: 'demo',
  protocol: 'chat',
  base_url: supplier.base_url,
  adapter,
}
const base: Status = { app, enabled: true, ready: true, route, message: '' }
const disabled: Status = { app, enabled: false, ready: false, route: null, message: '' }
const active: Status = { ...base, route: { ...route, filters } }

type Options = {
  result?: Status
  available?: Filter[]
  legacy?: boolean
  external?: boolean
  readonly?: boolean
  report?: Fields
}
async function setup({
  result = base,
  available = filters,
  legacy = false,
  external = false,
  readonly = false,
  report = { before: route, after: { ...route, filters }, message: '检查处理阶段' },
}: Options = {}) {
  const user = userEvent.setup()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const launch = vi.fn()
  const read = vi.fn(async (_: string, action: Action) =>
    action.capability.id === 'proxy.status'
      ? { ...result, available_filters: available }
      : {
          items: [
            {
              at: 100,
              provider_id: 'p',
              provider_revision: 1,
              attempt_number: 1,
              policy: 'fixed',
              reason: 'fixed',
              outcome: 'failed',
              filters: [{ ...metadata, body: 'hidden-test-message' }, events],
              filter_failure: 'event',
              response: 'hidden-test-message',
            },
          ],
          has_more: false,
          next_offset: null,
        },
  )
  const invoke = vi.fn(async (_: string, _action: Action, _input: Fields) => ({
    status: 'preview',
    operation_id: 'grant-operation',
    result: report,
  }))
  const confirm = vi.fn(async () => ({ status: 'ok', result: report }))
  const action = (id: string, effect = 'read') => ({
    app,
    plugin: 'proxy',
    instance: 'default',
    capability: {
      id,
      effect,
      description: '',
      title: id,
      output_schema: {},
      input_schema: {
        properties: {
          alternatives: {},
          weight: {},
          allow_retry: {},
          ...(!legacy && { filters: { type: 'array' } }),
        },
      },
    },
  })
  function Panel() {
    const [request, setRequest] = useState<Request>()
    const dashboard = {
      api: { read, invoke, confirm },
      local: { id: 'local' },
      snapshot: {
        node: { id: 'local', name: 'Test', online: true },
        bindings: external
          ? [{ capability: 'gateway.local.chat', app, instance: 'default', plugin: 'custom' }]
          : [],
        plugins: [
          {
            builtin: true,
            status: 'ready',
            enabled: true,
            manifest: {
              id: 'gateway',
              apps: [app],
              instances: ['default'],
              capabilities: ['chat', 'anthropic', 'responses'].map((protocol) => ({
                id: 'gateway.local.' + protocol,
                version: 1,
              })),
            },
          },
        ],
      },
      actions: [
        action('proxy.status'),
        action('proxy.history'),
        ...(!readonly ? [action('proxy.configure', 'write')] : []),
      ],
      launch: (req: Request) => {
        launch(req)
        setRequest(req)
      },
    } as unknown as Dashboard
    return (
      <Workspace.Provider value={dashboard}>
        <LocalProxy
          items={[
            supplier,
            { ...supplier, id: 'q', name: 'B' },
            { ...supplier, id: 'other', protocol: 'anthropic' },
          ]}
          people={[account]}
        />
        {request && <ActionDialog request={request} onClose={() => setRequest(undefined)} />}
      </Workspace.Provider>
    )
  }
  render(
    <QueryClientProvider client={client}>
      <Panel />
    </QueryClientProvider>,
  )
  const region = within(await screen.findByRole('region', { name: 'Codex 本机代理' }))
  const button = (name: string | RegExp) => region.getByRole('button', { name }) as HTMLButtonElement
  const stage = (name: string) => region.getByLabelText('Codex ' + name) as HTMLInputElement
  async function preview() {
    await user.click(button('预览更新'))
    const dialog = within(await screen.findByRole('dialog'))
    await user.click(dialog.getByText('预览操作'))
    return { dialog, submit: (await dialog.findByText('确认执行')) as HTMLButtonElement }
  }
  return { user, region, button, stage, read, launch, invoke, confirm, preview, client }
}
afterEach(cleanup)

it('keeps all stages off by default, orders selected references and requires per-stage raw-content approval', async () => {
  const { user, button, stage, read, invoke, confirm, preview } = await setup({
    available: [events, metadata, store],
  })
  await user.click(button(/可选处理阶段 · 全部关闭/))
  for (const label of ['请求转换', '隐私处理', '流式事件处理']) expect(stage(label).checked).toBe(false)
  expect(button('预览更新').disabled).toBe(true)
  await user.click(stage('流式事件处理'))
  await user.click(stage('隐私处理'))
  await user.click(stage('请求转换'))
  expect(read).toHaveBeenCalledTimes(1)
  expect(invoke).not.toHaveBeenCalled()
  const { dialog, submit } = await preview()
  expect(invoke.mock.calls[0][2]).toEqual({ enabled: true, provider_id: 'p', filters: refs })
  const review = within(dialog.getByRole('group', { name: '逐项核对原文访问授权' }))
  expect(review.getAllByText(/2000 毫秒 · 超时或失败即中止/)).toHaveLength(3)
  expect(review.getByText(/消息中的敏感信息仍会发给上游/)).toBeDefined()
  expect(review.getByText(/每条 SSE 事件原文/)).toBeDefined()
  expect(review.getByText(/顶层 store 设为 false/)).toBeDefined()
  expect(review.getByText(new RegExp(store.digest))).toBeDefined()
  for (const label of ['请求转换', '流式事件处理', '隐私处理']) {
    expect(submit.disabled).toBe(true)
    fireEvent.submit(submit.closest('form')!)
    expect(confirm).not.toHaveBeenCalled()
    await user.click(review.getByLabelText('允许' + label + '插件读取原文'))
  }
  expect(submit.disabled).toBe(false)
  await user.click(submit)
  await dialog.findByText('操作已完成')
  expect(confirm).toHaveBeenCalledExactlyOnceWith('local', 'grant-operation')
})

it('supports skipped stages and rejects a conflicting preview without exposing unexpected processor fields', async () => {
  const { user, button, stage, invoke, confirm, preview } = await setup({
    report: {
      before: route,
      after: { ...route, filters: [store, { ...events, body: 'hidden-test-message' }] },
    },
  })
  await user.click(button(/可选处理阶段/))
  await user.click(stage('流式事件处理'))
  await user.click(stage('请求转换'))
  await user.click(stage('请求转换'))
  const { dialog, submit } = await preview()
  expect(invoke.mock.calls[0][2].filters).toEqual([refs[2]])
  expect(dialog.getByRole('alert').textContent).toContain('无法核对处理阶段')
  expect(document.body.textContent).not.toContain('hidden-test-message')
  expect(submit.disabled).toBe(true)
  fireEvent.submit(submit.closest('form')!)
  expect(confirm).not.toHaveBeenCalled()
})

it('preserves unrelated routing settings and requires explicit removal of stale pins', async () => {
  const result = {
    ...active,
    ready: false,
    route: {
      ...route,
      filters,
      routing: {
        weight: 3,
        allow_retry: true,
        selector: { ...adapter, id: 'routing-weighted' },
        alternatives: [{ weight: 7, route: { ...route, provider_id: 'q', filters } }],
      },
    },
  }
  const { user, stage, button, launch, region } = await setup({ result, available: [metadata, events] })
  expect(region.getByRole('alert').textContent).toContain('此项授权已失效')
  expect(stage('请求转换').checked).toBe(true)
  expect(button('预览更新').disabled).toBe(true)
  await user.click(stage('请求转换'))
  await user.click(button('预览更新'))
  expect(launch.mock.calls[0][0].input).toEqual({
    enabled: true,
    provider_id: 'p',
    weight: 3,
    allow_retry: true,
    alternatives: [{ provider_id: 'q', weight: 7 }],
    filters: [refs[1], refs[2]],
  })
})

it('does not replace changed digests silently and clears the list only on explicit opt-out', async () => {
  const result = { ...base, ready: false, route: { ...route, filters: [metadata] } }
  const { button, user, stage, preview, invoke, confirm } = await setup({
    result,
    available: [{ ...metadata, digest: 'f'.repeat(64) }],
    report: { before: result.route, after: route },
  })
  expect(button('预览更新').disabled).toBe(true)
  await user.click(stage('隐私处理'))
  const { submit } = await preview()
  expect(invoke.mock.calls[0][2]).toEqual({ enabled: true, provider_id: 'p', filters: [] })
  expect(submit.disabled).toBe(false)
  await user.click(submit)
  expect(confirm).toHaveBeenCalledTimes(1)
})

it('requires explicit cancellation of incompatible request filters before changing protocol', async () => {
  const { region, user, button, stage } = await setup({ result: active })
  await user.selectOptions(region.getByLabelText('Codex 代理供应商'), 'other')
  expect(stage('请求转换').checked).toBe(true)
  expect(button('预览更新').disabled).toBe(true)
  await user.click(stage('请求转换'))
  expect(button('预览更新').disabled).toBe(false)
  expect(stage('请求转换').disabled).toBe(true)
  expect(stage('流式事件处理').checked).toBe(true)
})

it('shows installation guidance for unbound stages without authorizing or invoking anything', async () => {
  const { region, user, button, read, invoke } = await setup({ result: disabled, available: [] })
  await user.click(button(/可选处理阶段/))
  await user.click(region.getByText('请求转换 · 安装与绑定示例'))
  const commands = region.getByText(/agentdrome plugin install/, {
    selector: 'details[open] > pre',
  }).textContent
  expect(commands).toContain('agentdrome plugin install ./agentdrome-filter-store --trust')
  expect(commands).toContain('agentdrome plugin bind gateway.filter.request filter-store --app codex --apply')
  expect(read).toHaveBeenCalledTimes(1)
  expect(invoke).not.toHaveBeenCalled()
})

it('limits authorizations to the built-in gateway', async () => {
  const { region, button, user, stage } = await setup({ external: true })
  await user.click(button(/可选处理阶段/))
  expect(region.getByText(/无法确认当前协议使用内置 gateway/)).toBeDefined()
  expect(stage('隐私处理').disabled).toBe(true)
  expect(stage('流式事件处理').disabled).toBe(true)
})

it('keeps pinned grants visible and supports stopping without a compatible editor', async () => {
  const { region, user, button, launch } = await setup({ result: active, legacy: true })
  expect(region.getByText(/处理顺序 · 请求转换 → 隐私处理 → 流式事件处理/)).toBeDefined()
  expect(region.queryByText('预览更新')).toBeNull()
  await user.click(button('预览停用'))
  expect(launch.mock.calls[0][0].input).toEqual({ enabled: false })
})

it('shows the failed stage and keeps raw processor details out of history and caches', async () => {
  const { region, user, button, client } = await setup({ readonly: true })
  expect(region.queryByText(/可选处理阶段/)).toBeNull()
  await user.click(button('查看路由记录'))
  await region.findByText('处理顺序 · 隐私处理 → 流式事件处理 · 流式事件处理失败')
  expect(document.body.textContent).not.toContain('hidden-test-message')
  expect(JSON.stringify(client.getQueriesData({ queryKey: ['read'] }))).not.toContain('hidden-test-message')
})

it('refuses duplicate stages, invalid policies, hidden candidate grants and silent removal from a quick action', () => {
  for (const value of [
    [store, store],
    [events, metadata],
    [{ ...store, timeout_ms: 5000 }],
    [{ ...events, on_error: 'skip' }],
    [{ ...metadata, digest: 'unknown' }],
    [{ ...events, stage: 'opaque' }],
  ])
    expect(parseFilters(value)).toBeNull()
  const input = { enabled: true, provider_id: 'p' }
  expect(reviewFilters(input, { before: active.route, after: route }, app)).toBeNull()
  expect(
    reviewFilters(input, { after: { ...route, routing: { alternatives: [{ route: active.route }] } } }, app),
  ).toBeNull()
  expect(
    reviewFilters({ ...input, filters: refs }, { after: { ...active.route, protocol: 'anthropic' } }, app),
  ).toBeNull()
  expect(reviewFilters({ enabled: false }, { before: active.route, after: null }, app)).toEqual([])
})

it('does not authorize the same processor twice when one plugin is bound to multiple stages', async () => {
  const duplicated = [store, { ...metadata, id: store.id }]
  const { button, user, stage, region } = await setup({ available: duplicated })
  await user.click(button(/可选处理阶段/))
  await user.click(stage('请求转换'))
  expect(stage('隐私处理').disabled).toBe(true)
  expect(region.getByText('同一插件只能授权给一个阶段。')).toBeDefined()
  await user.click(stage('请求转换'))
  expect(stage('隐私处理').disabled).toBe(false)
  expect(parseFilters(duplicated)).toBeNull()
})

it('refuses to flatten inconsistent authorization across alternatives, but keeps the stop control', async () => {
  const result = {
    ...active,
    route: {
      ...route,
      filters,
      routing: {
        weight: 1,
        allow_retry: false,
        selector: { ...adapter, id: 'routing-fixed' },
        alternatives: [{ weight: 1, route: { ...route, provider_id: 'q', filters: [metadata] } }],
      },
    },
  }
  const { region, button, user, launch } = await setup({ result })
  expect(region.getByText(/无法核对所有候选的处理授权/)).toBeDefined()
  expect(region.queryByText('预览更新')).toBeNull()
  expect(region.queryByText(/agentdrome proxy exec/)).toBeNull()
  await user.click(button('预览停用'))
  expect(launch.mock.calls[0][0].input).toEqual({ enabled: false })
})

it('rejects stale external adapters even if the current catalog only lists the built-in gateway', async () => {
  const result = { ...base, route: { ...route, adapter: { ...adapter, id: 'third-party' } } }
  const { user, button, stage } = await setup({ result })
  await user.click(button(/可选处理阶段/))
  expect(stage('隐私处理').disabled).toBe(true)
  expect(stage('流式事件处理').disabled).toBe(true)
})

it('supports privacy and event processing on Gemini while withholding request transformation', () => {
  const agy = { ...route, app: 'agy', protocol: 'gemini', filters: [metadata, events] }
  expect(reviewFilters({ enabled: true, filters: refs.slice(1) }, { after: agy }, 'agy')).toEqual([
    metadata,
    events,
  ])
  expect(reviewFilters({ enabled: true, filters: refs }, { after: { ...agy, filters } }, 'agy')).toBeNull()
})
