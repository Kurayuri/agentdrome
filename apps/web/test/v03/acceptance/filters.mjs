// The same browser client, instance, caller and upstream serve all
// requests. Only the approved request stage may add the store=false field.
import assert from 'node:assert/strict'
import { button } from '../identity-fixture.mjs'
import { instance, sendText, stopInstance } from '../instances-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { bind, inspect, mutate, open, publish, switchPane, upload } from '../plugins-fixture.mjs'
import { enableProxy, openProviders } from '../providers-fixture.mjs'
import { startProxy } from './development.mjs'
import { inspect as select } from './evidence.mjs'
import { filter, results } from './plugin-samples.mjs'
import { remove } from './plugins.mjs'

export const grants = ['plugins.read', 'plugins.upload', 'plugins.execute', 'plugins.install',
  'plugins.uninstall', 'plugins.lifecycle', 'plugins.bind', 'plugins.filters', 'plugins.content']

const pins = host => {
  const rows = select(host, 'data/proxy/routes.sqlite3', 'SELECT body FROM routes')
  assert.equal(rows.length, 1)
  return JSON.parse(rows[0].body).filters?.map(row => row.digest) || []
}
const request = page => management(page).getByRole('article', { name: '请求转换', exact: true })

async function approve({ page, development }, item, revoke = false, cancel = false) {
  await button(request(page), revoke ? '撤回本阶段授权' : '核准本阶段正文访问').click()
  await review(page, { expected: [item.sha256, item.manifest.id], privateText: development.credential, cancel })
}

async function publishFilter({ page }, item) {
  await open(page)
  await upload(page, item)
  await inspect(page, item)
  await publish(page, item)
  await mutate(page, item, '启用插件')
  await bind(page, item, 'codex', 'default', 'gateway.filter.request')
  await switchPane(page, '正文访问')
}

async function post(ctx, version) {
  const { page, host, development: { server, label, model } } = ctx
  const events = results(host)
  const count = server.calls.length
  await startProxy(ctx)
  await sendText(page, label, 'private-fixture-filter-input')
  await instance(page, label).getByText('模拟上游已完成', { exact: true }).waitFor()
  await stopInstance(page, label)
  await closeManagement(page)
  assert.deepEqual(server.calls.slice(count), [
    { method: 'POST', path: '/v1/responses', model, authorized: true, ...(version && { store: false }) },
  ])
  assert.deepEqual(results(host), version ? [...events, 'filter_' + version] : events)
}

async function lostReply(ctx) {
  const { page, host, evidence, development: { server, label, model } } = ctx
  const attempts = () => select(host, 'data/proxy/routes.sqlite3',
    "SELECT request_id,attempt_number,outcome FROM attempts WHERE app='codex'")
  const prior = new Set(attempts().map(row => row.request_id))
  const count = server.calls.length
  await startProxy(ctx)
  server.dropNextReply()
  await sendText(page, label, 'private-fixture-lost-reply')
  await instance(page, label).getByText(/代理返回 50\d|代理连接已关闭/).waitFor()
  await stopInstance(page, label)
  const panel = await openProviders(page, '请求路径')
  const failed = panel.getByRole('row').filter({ hasText: '本机代理 →' }).filter({ hasText: /失败|结果未知/ })
  await failed.first().waitFor()
  const rows = attempts().filter(row => !prior.has(row.request_id))
  assert.equal(rows.length, 1)
  assert.equal(rows[0].attempt_number, 1)
  assert(['failed', 'unknown'].includes(rows[0].outcome))
  await failed.getByText(new RegExp(rows[0].request_id.slice(0, 8))).waitFor()
  await closeManagement(page)
  assert.deepEqual(server.calls.slice(count), [{ method: 'POST', path: '/v1/responses', model, authorized: true }])
  evidence('B09', '上游已接收请求但回执丢失时不重发', '外部客户端收到失败，上游记录一个 POST，目标只记一次尝试')
  evidence('B11', '失败请求也能回查实际路径和次数', '请求路径的失败行与目标数据库的请求编号和第 1 次尝试相符')
}

export async function run(ctx) {
  const { page, host, evidence, development } = ctx
  const first = filter('1')
  const next = filter('2')
  await publishFilter(ctx, first)
  await approve(ctx, first, false, true)
  assert.deepEqual(pins(host), [])
  await post(ctx)
  await open(page, '正文访问')
  await approve(ctx, first)
  assert.deepEqual(pins(host), [first.sha256])
  await post(ctx, '1')
  evidence('B10', '绑定及取消预演均不授予正文，核准后仅指定阶段生效', '未核准时处理器零调用，核准后仅调用一次，合成上游收到处理后的 store=false')

  const before = development.server.calls.length
  // A grouped processor must be replaced through its application binding.
  await publishFilter(ctx, next)
  await request(page).getByText(/原授权已不匹配/).waitFor()
  assert.deepEqual(pins(host), [first.sha256])
  await approve(ctx, next)
  assert.deepEqual(pins(host), [next.sha256])
  await approve(ctx, next, true)
  assert.deepEqual(pins(host), [])
  assert.equal(development.server.calls.length, before)
  await post(ctx)
  await open(page, '已登记插件')
  await remove(ctx, next)
  await mutate(page, first, '停用插件')
  await mutate(page, first, '卸载插件')
  const panel = await openProviders(page, '路由与启动')
  await button(panel, '停用代理').click()
  await review(page, { expected: [development.model, 'providers.configure'] })
  await panel.getByText(/尚未启用代理/).waitFor()
  await openProviders(page)
  await enableProxy(page, development)
  assert.deepEqual(pins(host), [])
  assert.equal(development.server.calls.length, before + 1)
  await closeManagement(page)
  evidence('B10', '摘要变化必须重新授权，撤销与重启代理不恢复旧授权', '换绑显示旧授权失效，撤回后上游再次收到原始请求，卸载并重新启用代理后无处理器授权')
  await lostReply(ctx)
}
