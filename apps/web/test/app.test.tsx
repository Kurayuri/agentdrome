// @vitest-environment jsdom
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { App } from '../src/App'
import { saveToken, tokenKey } from '../src/api'
import { emptyLayout, fold, layoutKey, rename, toggle } from '../src/navigation/layout'
import type { Fields, Snapshot } from '../src/contracts'

const home = { id: 'home', name: 'Test host', role: 'standalone', online: true, last_seen: 1 } as const
const agent = {
  id: 'test',
  name: 'Test plugin',
  apps: ['codex'],
  instances: ['default'],
  version: '1',
  protocol: 1,
  description: '',
  permissions: [],
  requires: [],
}
const cap = {
  version: 1,
  description: '',
  visibility: 'public',
  resource: '',
  presentation: '',
  input_schema: {},
  output_schema: {},
} as const
const sample: Snapshot = {
  node: home,
  nodes: [],
  bindings: [],
  plugins: [
    {
      enabled: true,
      status: 'ready',
      builtin: false,
      manifest: {
        ...agent,
        capabilities: [
          { ...cap, id: 'runtime.status', title: '运行状态', effect: 'read' },
          { ...cap, id: 'runtime.start', title: '启动', effect: 'write' },
          { ...cap, id: 'sensitive.export', title: '内部导出', effect: 'read', visibility: 'private' },
          {
            ...cap,
            id: 'device.refresh',
            title: '更新设备',
            effect: 'refresh',
            input_schema: {
              properties: {
                key: { type: 'string', writeOnly: true, title: '访问密钥' },
                count: { type: 'integer', title: '次数' },
              },
            },
          },
        ],
      },
    },
  ],
}

function mockApi(
  snapshot = sample,
  drop = false,
  results: Record<string, unknown> = {},
  preview?: Fields,
  confirmation: Fields = { status: 'verified' },
) {
  const events: { url: string; body: Fields; auth: string | null }[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init: RequestInit) => {
      const body = JSON.parse(String(init.body ?? '{}'))
      events.push({ url, body, auth: new Headers(init.headers).get('Authorization') })
      if (url.startsWith('/api/v1/snapshot')) return Response.json(snapshot)
      if (url.startsWith('/api/v1/audit')) return Response.json({ entries: [] })
      if (url === '/api/v1/invoke') {
        if (Object.hasOwn(results, body.capability))
          return Response.json({ status: 'ok', result: results[body.capability] })
        if (body.capability === 'runtime.status')
          return Response.json({ status: 'ok', result: { status: 'stopped', target: 'daemon' } })
        if (body.capability === 'telemetry.health')
          return Response.json({ status: 'ok', result: { pending: 0, scheduled: false, quota: false } })
        return Response.json({
          status: 'preview',
          operation_id: 'once',
          result: preview ?? { message: '确认目标', api_key: 'should-not-display' },
        })
      }
      if (url === '/api/v1/confirm') {
        if (drop) throw new Error('test network failure')
        return Response.json({ status: 'ok', result: confirmation })
      }
      throw new Error('unexpected call')
    }),
  )
  return events
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  history.replaceState(null, '', '/')
  sessionStorage.clear()
  localStorage.removeItem(layoutKey(home.id, home.id))
  saveToken('')
})

it('renames an unsorted custom group in an older navigation layout and keeps its slot after reload', async () => {
  mockApi()
  sessionStorage.setItem(tokenKey, 'test-token')
  const key = layoutKey(home.id, home.id)
  // Version 1 initially had no collapsed field.
  localStorage.setItem(key, JSON.stringify({
    version: 1, order: [], hidden: ['audit'],
    names: [{ id: 'u/one', label: '常用' }, { id: 'u/two', label: '其他' }],
    positions: [{ id: 'usage', group: 'u/one' }, { id: 'accounts', group: 'u/two' }],
  }))
  const user = userEvent.setup()
  const app = render(<App />)
  await user.click(await screen.findByRole('button', { name: '整理导航' }))
  const editor = within(await screen.findByRole('dialog'))
  await user.click(editor.getByRole('button', { name: /常用/ }))
  await user.click(editor.getByRole('button', { name: '重命名分组' }))
  const name = editor.getByLabelText('分组名称')
  await user.clear(name)
  await user.type(name, '统计')
  await user.click(editor.getByRole('button', { name: '确定' }))
  await user.click(editor.getByRole('button', { name: '保存导航' }))
  app.unmount()
  render(<App />)
  const rail = within(await screen.findByRole('navigation', { name: '主导航' }))
  const groups = rail.getAllByRole('group').slice(-2)
  expect(groups.map(g => g.getAttribute('aria-label'))).toEqual(['统计', '其他'])
  expect(within(groups[0]).getByRole('link', { name: '用量与配额' })).toBeTruthy()
  expect(rail.queryByRole('link', { name: '操作记录' })).toBeNull()
})

it('distinguishes colliding group names in the menu and move targets without renaming them', async () => {
  const navigation = ['first', 'second'].map(id => ({
    id, group: id, group_label: '数据', version: 1, label: '插件入口 ' + id,
    icon: 'chart', order: 3, capabilities: ['runtime.start'],
  }))
  const plugin = { ...sample.plugins[0], manifest: { ...sample.plugins[0].manifest, navigation } }
  mockApi({ ...sample, plugins: [plugin] })
  sessionStorage.setItem(tokenKey, 'test-token')
  const user = userEvent.setup()
  render(<App />)
  const rail = within(await screen.findByRole('navigation'))
  const titles = ['数据 · 宿主', '数据 · 插件 test/first', '数据 · 插件 test/second']
  for (const name of titles) expect(rail.getByRole('group', { name })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '整理导航' }))
  const editor = within(await screen.findByRole('dialog'))
  const targets = within(editor.getByLabelText('概览的分组'))
  for (const name of titles) expect(targets.getByRole('option', { name })).toBeTruthy()
  await user.click(editor.getByRole('button', { name: /插件 test\/second/ }))
  await user.click(editor.getByRole('button', { name: '重命名分组' }))
  const input = editor.getByLabelText('分组名称') as HTMLInputElement
  expect(input.value).toBe('数据')
  await user.clear(input)
  await user.type(input, '对账')
  await user.click(editor.getByRole('button', { name: '确定' }))
  await user.click(editor.getByRole('button', { name: '保存导航' }))
  expect(rail.getByRole('group', { name: '对账' })).toBeTruthy()
  expect(localStorage.getItem(layoutKey(home.id, home.id))).not.toContain(' · ')
})

it('searches visible pages by plugin and user group without invoking a plugin action', async () => {
  const navigation = [
    { id: 'start', version: 1, label: '设备启动器', group: 'devices', icon: 'cpu', order: 3, capabilities: ['runtime.start'] },
    { id: 'secret', version: 1, label: '隐藏页', group: 'devices', icon: 'cpu', order: 4, capabilities: ['runtime.start'] },
  ]
  const plugin = { ...sample.plugins[0], manifest: { ...sample.plugins[0].manifest, navigation } }
  const events = mockApi({ ...sample, plugins: [plugin] })
  const layout = fold(toggle(rename(emptyLayout(), 'devices', '常用功能'), 'p/test/secret'), 'devices')
  localStorage.setItem(layoutKey(home.id, home.id), JSON.stringify(layout))
  sessionStorage.setItem(tokenKey, 'test-token')
  const user = userEvent.setup()
  render(<App />)
  await user.click(await screen.findByRole('button', { name: '快速操作' }))
  expect(screen.getByRole('searchbox', { name: '搜索可用能力' })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '页面' }))
  const search = screen.getByRole('searchbox', { name: '搜索导航页面' })
  await user.type(search, '常用功能 test')
  expect(screen.queryByText('隐藏页')).toBeNull()
  expect(screen.getByRole('button', { name: /设备启动器/ })).toBeTruthy()
  await user.keyboard('{ArrowDown}{Enter}')
  expect(await screen.findByRole('heading', { level: 1, name: '设备启动器' })).toBeTruthy()
  expect(location.hash).toBe('#p/test/start')
  expect(events.some(e => e.body.capability === 'runtime.start')).toBe(false)
})

it('accepts a fragment token, erases it, and requires confirmation before applying a discovered action', async () => {
  const events = mockApi()
  const user = userEvent.setup()
  history.replaceState(null, '', '/#token=test-token')
  render(<App />)
  await screen.findByText('已停止')
  expect(location.hash).toBe('')
  expect(sessionStorage.getItem(tokenKey)).toBe('test-token')
  expect(events.every((item) => item.auth === 'Bearer test-token' && !item.url.includes('test-token'))).toBe(
    true,
  )
  expect(events.filter((e) => e.body.capability)).toHaveLength(1)
  await user.click(screen.getByRole('link', { name: 'Agent 实例' }))
  await user.click(await screen.findByRole('button', { name: '启动' }))
  await user.click(await screen.findByRole('button', { name: '预览操作' }))
  await screen.findByText('确认目标')
  expect(screen.queryByText('should-not-display')).toBeNull()
  expect(events.some((item) => item.url.endsWith('/confirm'))).toBe(false)
  await user.click(screen.getByRole('button', { name: '确认执行' }))
  await screen.findByText('操作已完成')
  expect(events.filter((item) => item.url.endsWith('/confirm')).map((item) => item.body)).toEqual([
    { node: 'home', operation_id: 'once' },
  ])
  await user.click(screen.getByRole('button', { name: '关闭窗口' }))
  await user.click(screen.getByRole('button', { name: '断开连接' }))
  expect(sessionStorage.getItem(tokenKey)).toBeNull()
})

it('preserves prompt indentation and final newlines without revealing write-only multiline inputs', async () => {
  const prompt = {
    ...cap,
    id: 'prompt.save',
    title: '保存提示词',
    effect: 'write' as const,
    input_schema: {
      required: ['body'],
      properties: {
        body: { type: 'string', format: 'multiline', title: '提示词正文', maxLength: 800 },
        note: { type: 'string', title: '备注' },
        private: { type: 'string', format: 'multiline', title: '私密字段', writeOnly: true, default: 'hidden' },
      },
    },
  }
  const plugin = { ...sample.plugins[0], manifest: { ...agent, capabilities: [prompt] } }
  const events = mockApi({ ...sample, plugins: [plugin] })
  const user = userEvent.setup()
  sessionStorage.setItem(tokenKey, 'test-token')
  render(<App />)
  await user.click(await screen.findByRole('button', { name: '快速操作' }))
  await user.click(screen.getByRole('button', { name: /保存提示词/ }))
  const body = await screen.findByLabelText(/提示词正文/) as HTMLTextAreaElement
  expect(body.tagName).toBe('TEXTAREA')
  expect(body.required).toBe(true)
  expect(body.maxLength).toBe(800)
  const hidden = screen.getByLabelText('私密字段') as HTMLInputElement
  expect(hidden.type).toBe('password')
  expect(hidden.value).toBe('')
  const text = '  Heading\n\n    example\n'
  await user.click(body)
  await user.paste(text)
  await user.type(screen.getByLabelText('备注'), '  note  ')
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  await screen.findByText('确认目标')
  expect(events.find((e) => e.body.capability === prompt.id)?.body.input).toEqual({ body: text, note: 'note' })
})

it('supports newly discovered fields without exposing private actions or replaying ambiguous writes', async () => {
  const events = mockApi(sample, true)
  const user = userEvent.setup()
  sessionStorage.setItem(tokenKey, 'user-token')
  render(<App />)
  await screen.findByText('已停止')
  await user.keyboard('{Control>}k{/Control}')
  expect(screen.queryByText(/内部导出/)).toBeNull()
  await user.click(await screen.findByRole('button', { name: /更新设备/ }))
  await user.type(screen.getByLabelText('访问密钥'), 'sample-value')
  await user.type(screen.getByLabelText('次数'), '3')
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  await screen.findByText('确认目标')
  expect(events.find((e) => e.body.capability === 'device.refresh')?.body.input).toEqual({
    key: 'sample-value',
    count: 3,
  })
  expect(document.body.innerHTML).not.toContain('sample-value')
  await user.click(screen.getByRole('button', { name: '确认执行' }))
  await screen.findByText(/不会自动重试/)
  expect(events.filter((e) => e.url.endsWith('/confirm'))).toHaveLength(1)
  expect(screen.queryByRole('button', { name: '确认执行' })).toBeNull()
})

it('clears invalid credentials and returns to login', async () => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => Response.json({ error: { code: 'unauthorized' } }, { status: 401 })),
  )
  history.replaceState(null, '', '/#token=expired')
  render(<App />)
  await waitFor(() => expect(screen.getByText(/令牌无效/)).toBeTruthy())
  expect(sessionStorage.getItem(tokenKey)).toBeNull()
  expect(location.hash).toBe('')
})

const telemetry: Snapshot = {
  ...sample,
  plugins: [
    {
      enabled: true,
      status: 'ready',
      builtin: true,
      manifest: {
        ...agent,
        apps: ['codex', 'agy'],
        capabilities: [
          { ...cap, id: 'telemetry.health', title: '采集状态', effect: 'read' },
          {
            ...cap,
            id: 'telemetry.sync',
            title: '同步用量与配额',
            effect: 'refresh',
            input_schema: {
              properties: {
                usage: { type: 'boolean', default: true },
                quota: { type: 'boolean', default: true },
              },
            },
          },
        ],
      },
    },
  ],
}

it('queries each application health separately and never syncs without an explicit preview', async () => {
  const events = mockApi(telemetry)
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#usage')
  const user = userEvent.setup()
  render(<App />)
  const sync = await screen.findByRole('button', { name: '同步 Codex' })
  await waitFor(() =>
    expect(
      events
        .filter((e) => e.body.capability === 'telemetry.health')
        .map((e) => e.body.app)
        .sort(),
    ).toEqual(['agy', 'codex']),
  )
  expect(screen.getByRole('button', { name: '同步 Antigravity' })).toBeTruthy()
  expect(screen.getByText(/“刷新”只读取账本/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '刷新' }))
  await waitFor(() => expect(events.filter((e) => e.body.capability === 'telemetry.health')).toHaveLength(4))
  expect(events.some((e) => e.body.capability === 'telemetry.sync')).toBe(false)
  await user.click(sync)
  expect((screen.getByLabelText('采集用量') as HTMLInputElement).checked).toBe(true)
  expect((screen.getByLabelText('采集配额') as HTMLInputElement).checked).toBe(false)
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(events.find((e) => e.body.capability === 'telemetry.sync')?.body).toMatchObject({
    app: 'codex',
    input: { usage: true, quota: false },
  })
  await user.click(screen.getByRole('button', { name: '取消' }))
  expect(events.some((e) => e.url.endsWith('/confirm'))).toBe(false)
})

it.each([
  {
    usage: { status: 'ok', records: 40000, has_more: true, remaining: 1234, deferred: 2 },
    message: /1,234 条用量待入账，2 个来源延后采集/,
  },
  {
    usage: { status: 'ok', records: 400, has_more: true, remaining: null },
    message: /还有用量待入账/,
  },
  {
    usage: { status: 'ok', records: 0, has_more: false, deferred: 1 },
    message: /1 个来源延后采集/,
  },
  {
    usage: { status: 'ok', records: 0, has_more: false, remaining: 0, deferred: 0 },
    message: /本次没有采集到新的用量记录/,
  },
])('explains an incomplete or empty sync after confirmation ($message)', async ({ usage, message }) => {
  const events = mockApi(telemetry, false, {}, undefined, { status: 'ok', usage })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#usage')
  const user = userEvent.setup()
  render(<App />)
  await user.click(await screen.findByRole('button', { name: '同步 Codex' }))
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(events.some((e) => e.url.endsWith('/confirm'))).toBe(false)
  await user.click(await screen.findByRole('button', { name: '确认执行' }))
  await screen.findByText(message)
  expect(screen.queryByText('操作已完成')).toBeNull()
  expect(events.filter((e) => e.url.endsWith('/confirm'))).toHaveLength(1)
  expect(events.filter((e) => e.body.capability === 'telemetry.sync')).toHaveLength(1)
})

it('does not issue commands for disputed bindings and can select and replace a plugin', async () => {
  const a = sample.plugins[0]
  const b = { ...a, manifest: { ...a.manifest, id: 'other' } }
  const events = mockApi({ ...sample, plugins: [a, b] })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#plugins')
  const user = userEvent.setup()
  render(<App />)
  const buttons = await screen.findAllByRole('button', { name: '选择 other' })
  expect(events.filter((e) => e.url.endsWith('/invoke'))).toHaveLength(0)
  await user.click(buttons[0])
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(events.find((e) => e.body.capability === 'plugin.bind')?.body.input).toEqual({
    capability: 'runtime.status',
    plugin: 'other',
    app: 'codex',
    instance: 'default',
  })
})

it('repairs an old scoped store with one global choice and previews displaced bindings', async () => {
  const members = ['store.list', 'store.edit', 'store.internal']
  const previous = { plugin: 'older', app: 'codex', instance: 'default', capability: 'store.list' }
  const s: Snapshot = {
    ...sample,
    groups: [{ scope: 'global', members }],
    bindings: [previous],
    plugins: [
      {
        ...sample.plugins[0],
        manifest: {
          ...agent,
          id: 'store',
          apps: [],
          instances: [],
          capabilities: members.map((id) => ({
            ...cap,
            id,
            title: id,
            effect: 'read',
            visibility: id === 'store.internal' ? 'private' : 'public',
          })),
        },
      },
    ],
  }
  const bindings = members.map((capability) => ({ capability, plugin: 'store', app: '', instance: '' }))
  const events = mockApi(s, false, {}, { bindings, replaced: [previous], migrates_data: false })
  const user = userEvent.setup()
  history.replaceState(null, '', '/#plugins')
  sessionStorage.setItem(tokenKey, 'test-token')
  render(<App />)
  expect(await screen.findByText(/旧的局部绑定已暂停/)).toBeTruthy()
  expect(screen.queryByText('store.internal')).toBeNull()
  await user.click(screen.getByRole('button', { name: '选择 store' }))
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(await screen.findByText('将同时绑定 3 项能力')).toBeTruthy()
  expect(screen.getByText(/store.list · codex \/ default · older/)).toBeTruthy()
  expect(events.find((e) => e.body.capability === 'plugin.bind')?.body.input).toEqual(bindings[0])
  expect(events.some((e) => e.body.capability === 'store.internal')).toBe(false)
})

it('keeps secret account fields out of the preview and destination choices scoped to a hub', async () => {
  const account: Snapshot = {
    ...sample,
    node: { ...home, role: 'hub' },
    nodes: [{ ...home, id: 'worker', name: 'Worker', role: 'node' }],
    plugins: [
      {
        enabled: true,
        status: 'ready',
        builtin: true,
        manifest: {
          ...agent,
          apps: [],
          capabilities: [
            {
              ...cap,
              id: 'account.save',
              title: '保存账号',
              visibility: 'local',
              effect: 'write',
              input_schema: {
                required: ['name', 'app', 'kind', 'custody'],
                properties: {
                  name: { type: 'string' },
                  app: { type: 'string', enum: ['agy', 'codex'] },
                  kind: { type: 'string', enum: ['api_key', 'native'] },
                  custody: { type: 'string', enum: ['local', 'hub'] },
                  api_key: { type: 'string', writeOnly: true },
                  nodes: { type: 'array', items: { type: 'string' } },
                },
              },
            },
          ],
        },
      },
    ],
  }
  const events = mockApi(account)
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#accounts')
  const user = userEvent.setup()
  render(<App />)
  await user.click(await screen.findByRole('button', { name: /添加账号/ }))
  expect(document.querySelector('[name=api_key]')).toBeNull()
  expect(screen.queryByText('Worker')).toBeNull()
  await user.type(screen.getByLabelText(/名称/), 'demo')
  await user.selectOptions(screen.getByLabelText(/应用/), 'codex')
  await user.selectOptions(screen.getByLabelText(/类型/), 'api_key')
  await user.selectOptions(screen.getByLabelText(/托管位置/), 'hub')
  await user.type(screen.getByLabelText(/API Key/), 'demo-secret')
  await user.click(screen.getByLabelText('Worker'))
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  await screen.findByText('确认目标')
  expect(events.find((e) => e.body.capability === 'account.save')?.body.input).toEqual({
    name: 'demo',
    app: 'codex',
    kind: 'api_key',
    custody: 'hub',
    api_key: 'demo-secret',
    nodes: ['worker'],
  })
  expect(document.body.innerHTML).not.toContain('demo-secret')
})

it('marks assigned providers as hub-managed, never offers edit or delete, and explains missing app support', async () => {
  const snapshot: Snapshot = {
    ...sample,
    node: { ...home, role: 'node' },
    nodes: [{ ...home, id: 'hub', name: 'Main', role: 'hub' }],
    plugins: [
      {
        enabled: true,
        status: 'ready',
        builtin: true,
        manifest: {
          ...agent,
          apps: [],
          capabilities: [
            { ...cap, id: 'provider.list', title: '供应商列表', effect: 'read' },
            { ...cap, id: 'provider.save', title: '编辑供应商', effect: 'write' },
            { ...cap, id: 'provider.remove', title: '删除供应商', effect: 'write' },
          ],
        },
      },
    ],
  }
  mockApi(snapshot, false, {
    'provider.list': {
      providers: [
        {
          id: 'team',
          name: 'Team',
          app: 'codex',
          account_id: 'shared',
          assigned: true,
          custody: 'hub',
          model: 'sample-model',
          protocol: 'responses',
        },
      ],
    },
  })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#accounts')
  render(<App />)
  await screen.findByText('中心分配')
  expect(screen.getByText('中心托管')).toBeTruthy()
  expect(screen.getByText('缺少应用插件')).toBeTruthy()
  expect(screen.queryByRole('button', { name: '编辑' })).toBeNull()
  expect(screen.queryByRole('button', { name: '删除' })).toBeNull()
})

it('shows the local host once in the list and makes offline nodes non-actionable', async () => {
  const hub = { ...home, role: 'hub' } as const
  mockApi({
    ...sample,
    node: hub,
    nodes: [hub, { ...home, id: 'worker', name: 'Remote', role: 'node', online: false }],
  })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#nodes')
  render(<App />)
  expect(await screen.findByText('Test host · 本机')).toBeTruthy()
  expect(within(screen.getByRole('region', { name: '节点列表' })).getAllByRole('row')).toHaveLength(3)
  expect((screen.getByRole('button', { name: '切换' }) as HTMLButtonElement).disabled).toBe(true)
})

it('resolves native capabilities independently of collectors and pending delivery without scanning', async () => {
  const collector = { ...cap, id: 'usage.collect', title: '采集', effect: 'read' } as const
  const extra = {
    ...sample.plugins[0],
    manifest: { ...agent, id: 'extra-usage', apps: ['claude', 'gemini'], capabilities: [collector] },
  }
  const events = mockApi({
    ...sample,
    plugins: [
      ...sample.plugins,
      extra,
      { ...extra, manifest: { ...extra.manifest, id: 'other', apps: ['gemini'] } },
      {
        ...extra,
        manifest: {
          ...agent,
          id: 'outbox',
          apps: ['pi'],
          capabilities: [{ ...cap, id: 'telemetry.sync', title: '同步', effect: 'refresh' }],
        },
      },
      {
        ...extra,
        manifest: {
          ...agent,
          id: 'catalog',
          apps: [],
          capabilities: [{
            ...cap, id: 'provider.save', title: '保存', effect: 'write',
            input_schema: { properties: { app: { enum: ['codex', 'agy'] } } },
          }],
        },
      },
    ],
  })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#nodes')
  render(<App />)
  const matrix = within(await screen.findByRole('region', { name: '应用能力' }))
  const row = (name: RegExp) => within(matrix.getByRole('row', { name }))
  expect(row(/Claude Code/).getByText('可采集')).toBeTruthy()
  expect(row(/Claude Code/).getAllByText('不可用')).toHaveLength(3)
  expect(row(/Gemini CLI/).getByText('需核对绑定')).toBeTruthy()
  expect(row(/Pi/).getAllByText('不可用')).toHaveLength(4)
  expect(row(/Codex/).getByText('可启动')).toBeTruthy()
  expect(row(/Codex/).getByText('保存')).toBeTruthy()
  expect(events.some(({ body }) => ['usage.collect', 'telemetry.sync'].includes(String(body.capability)))).toBe(false)
})

const ledger = {
  ...sample.plugins[0],
  manifest: {
    ...agent,
    apps: [],
    capabilities: ['summary', 'history', 'quota', 'import'].map((id) => ({
      ...cap,
      id: 'telemetry.' + id,
      title: id,
      effect: 'read' as const,
      input_schema: { properties: { channel: { type: 'string', enum: ['sessions', 'gateway'] } } },
      output_schema: { type: 'object', required: id === 'summary'
        ? ['requests', 'input', 'output', 'cost_usd', 'groups'] : ['records', 'has_more'] },
    })),
  },
}

it('never offers to split a ledger and submits exact bindings when releasing an ordinary capability', async () => {
  const binding = { capability: 'runtime.status', plugin: 'test', app: 'codex', instance: '' }
  const b = { ...ledger, manifest: { ...ledger.manifest, id: 'other' } }
  const bound = ledger.manifest.capabilities.map((c) => ({ ...binding, capability: c.id, app: '' }))
  const events = mockApi({
    ...sample,
    plugins: [
      ledger,
      b,
      {
        ...sample.plugins[0],
        manifest: { ...agent, id: 'operator', capabilities: sample.plugins[0].manifest.capabilities },
      },
    ],
    bindings: [...bound, { ...binding, plugin: 'operator' }],
  })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#plugins')
  const user = userEvent.setup()
  render(<App />)
  await screen.findByText('整组绑定')
  expect(screen.queryByRole('button', { name: /改用|选择 other/ })).toBeNull()
  await user.click(screen.getByRole('button', { name: '解绑' }))
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(events.find((e) => e.body.capability === 'plugin.unbind')?.body.input).toEqual({
    ...binding,
    plugin: 'operator',
  })
})

it('keeps gateway and session requests separate and never asks for gateway quota', async () => {
  const events = mockApi({ ...sample, node: { ...home, role: 'hub' }, plugins: [ledger] }, false, {
    'telemetry.summary': { groups: [], requests: 0 },
    'telemetry.history': { records: [] },
    'telemetry.quota': { observations: [] },
  })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#usage')
  const user = userEvent.setup()
  render(<App />)
  await screen.findByText('所选时段暂无用量记录')
  await user.click(screen.getByRole('button', { name: '网关实测' }))
  await screen.findByText('所选范围暂无网关回包用量')
  const channels = (capability: string) =>
    events.filter((e) => e.body.capability === capability).map((e) => (e.body.input as Fields).channel)
  expect(channels('telemetry.summary')).toEqual(['sessions', 'gateway'])
  expect(channels('telemetry.history')).toEqual(['sessions', 'gateway'])
  expect(channels('telemetry.quota')).toEqual([undefined])
  expect(screen.queryByText('配额观测')).toBeNull()
})

it('accepts fragment credentials only, removing accidental query credentials without losing navigation', async () => {
  const events = mockApi()
  history.replaceState(null, '', '/?source=local&token=invalid#plugins')
  render(<App />)
  expect(screen.getByText('连接 Agentdrome')).toBeTruthy()
  expect(location.search).toBe('?source=local')
  expect(location.hash).toBe('#plugins')
  expect(sessionStorage.getItem(tokenKey)).toBeNull()
  expect(localStorage.getItem(tokenKey)).toBeNull()
  expect(events).toHaveLength(0)
})

it('uses memory only when browser storage is unavailable and still logs out', async () => {
  const events = mockApi()
  history.replaceState(null, '', '/#token=temporary')
  const user = userEvent.setup()
  vi.stubGlobal('sessionStorage', {
    getItem() {
      throw new Error()
    },
    setItem() {
      throw new Error()
    },
    removeItem() {
      throw new Error()
    },
  })
  render(<App />)
  await screen.findByText('已停止')
  expect(location.hash).toBe('')
  expect(events.every((e) => e.auth === 'Bearer temporary')).toBe(true)
  await user.click(screen.getByRole('button', { name: '断开连接' }))
  expect(screen.getByText('连接 Agentdrome')).toBeTruthy()
})

it('displays grants as local metadata and warns about a host-expanded binding before confirming', async () => {
  const plugin = sample.plugins[0]
  const replacement = {
    ...plugin,
    grants: ['pricing.list'],
    missing_grants: ['catalog.import'],
    manifest: { ...plugin.manifest, id: 'replacement' },
  }
  const bindings = ['runtime.status', 'runtime.start', 'runtime.launch'].map((capability) => ({
    app: 'codex',
    instance: 'default',
    plugin: 'replacement',
    capability,
  }))
  const events = mockApi(
    { ...sample, plugins: [plugin, replacement] },
    false,
    {},
    {
      bindings,
      migrates_data: false,
      missing_grants: ['catalog.import'],
    },
  )
  const user = userEvent.setup()
  history.replaceState(null, '', '/#plugins')
  sessionStorage.setItem(tokenKey, 'test-token')
  render(<App />)
  expect(await screen.findByText(/项依赖未授权/)).toBeTruthy()
  expect(screen.getByText(/已授权调用.*pricing.list/)).toBeTruthy()
  expect(screen.getByText(/未授权依赖.*catalog.import/)).toBeTruthy()
  expect(screen.queryByRole('button', { name: /授权/ })).toBeNull()
  await user.click(screen.getAllByRole('button', { name: '选择 replacement' })[0])
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  expect(await screen.findByText('将同时绑定 3 项能力')).toBeTruthy()
  expect(screen.getByText(/现有数据不会迁移/)).toBeTruthy()
  expect(screen.getByText(/runtime.launch/)).toBeTruthy()
  expect(events.filter((e) => e.body.capability).map((e) => e.body.capability)).toEqual(['plugin.bind'])
})

it('continues an unfinished review with a new preview and blocks a failed review', async () => {
  const a = sample.plugins[0]
  const b = { ...a, manifest: { ...a.manifest, id: 'alternative' } }
  const review = {
    message: '本轮已核对部分历史',
    records: 32,
    continuable: true,
    safe: false,
    comparison: { new: 32 },
  }
  const events = mockApi({ ...sample, plugins: [a, b] }, false, {}, { review })
  sessionStorage.setItem(tokenKey, 'test-token')
  history.replaceState(null, '', '/#plugins')
  const user = userEvent.setup()
  render(<App />)
  await user.click((await screen.findAllByRole('button', { name: '选择 alternative' }))[0])
  await user.click(screen.getByRole('button', { name: '预览操作' }))
  const next = await screen.findByRole('button', { name: '继续核对' })
  expect(screen.queryByRole('button', { name: '确认执行' })).toBeNull()
  review.continuable = false
  review.message = '本轮发现重复事件'
  await user.click(next)
  const confirm = await screen.findByRole('button', { name: '确认执行' })
  expect(confirm.hasAttribute('disabled')).toBe(true)
  await user.click(confirm)
  const previews = events.filter((e) => e.body.capability === 'plugin.bind')
  expect(previews).toHaveLength(2)
  expect(previews[1].body.input).toEqual(previews[0].body.input)
  expect(events.some((e) => e.url.endsWith('/confirm'))).toBe(false)
})
