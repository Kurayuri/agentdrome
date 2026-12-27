// One confirmed write per revision. Check the request count, target receipt,
// independent storage and visible result separately, including after step-up.
import assert from 'node:assert/strict'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'
import { inspect } from './acceptance/evidence.mjs'
import { button, reauthenticate } from './identity-fixture.mjs'
import { pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { configureProvider, openProviders, upstream } from './providers-fixture.mjs'

const expiry = process.argv[2] === '--expiry'
assert(process.argv.length === (expiry ? 3 : 2))
const caller = 'checked-limit'
const file = 'data/callers/callers.sqlite3'
const grants = ['providers.read', 'providers.credentials', 'providers.catalog', 'providers.configure', 'providers.callers']
const server = await upstream()
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let hub, target
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', event => errors.push(event.error().name))
  hub = await prepareConsole(context, { role: 'hub', name: 'Caller hub' })
  target = await prepareConsole(context, { name: 'Caller target' })
  await pairConsoles(hub, target, grants)
  const { page } = hub
  const read = () => inspect(target.host, file,
    "SELECT used,enabled,json_extract(policy,'$.revision') AS revision FROM callers WHERE app = 'codex' AND caller = ?",
    caller)[0]
  await switchTarget(page, target.name)
  await reauthenticate(page)
  const start = Date.now()
  await configureProvider(page, {
    name: 'Offline provider', model: 'proxy-model', endpoint: server.endpoint, credential: server.credential,
  })
  const panel = await openProviders(page, '路由与启动')
  const group = panel.getByRole('group', { name: caller, exact: true })
  const confirmations = []
  const isConfirmation = request => request.url() === hub.host.origin + '/api/v1/management' &&
    request.postDataJSON()?.command?.type === 'confirm'
  page.on('request', request => {
    if (isConfirmation(request)) confirmations.push(request.postDataJSON().command.id)
  })
  const last = expiry ? 4 : 50
  for (let revision = 1; revision <= last; revision++) {
    const enabled = revision % 2 === 1
    if (enabled) {
      if (revision === 1) {
        await button(panel, '新增调用方').click()
        await panel.getByLabel('调用方 ID').fill(caller)
      } else {
        await button(group, '调整限额').click()
      }
      await panel.getByLabel('每日尝试次数').fill(String(revision + 1))
      await button(panel, '预览调用限额').click()
    } else {
      if (expiry && revision === last) {
        console.log('B12 · 等待五分钟验证到期')
        await delay(Math.max(0, start + 275_000 - Date.now()))
      }
      await button(group, '撤销调用方').click()
      if (expiry && revision === last) {
        const modal = page.getByRole('dialog', { name: '核对管理操作' })
        const confirm = button(modal, '确认执行')
        await confirm.waitFor()
        assert(await confirm.isEnabled())
        await button(modal, '再次验证').waitFor({ timeout: 40_000 })
        assert(await confirm.isDisabled())
        assert.deepEqual({ ...read() }, { revision: 3, enabled: 1, used: 0 })
        assert.equal(confirmations.length, 3)
        console.log('B12 · 验证过期时仍为修订 3，未发送撤权确认')
      }
    }
    const [reply] = await Promise.all([
      page.waitForResponse(response => isConfirmation(response.request())),
      review(page, { expected: [caller, target.name, 'providers.callers'] }),
    ])
    assert(reply.ok(), 'Unexpected confirmation response: ' + reply.status())
    const { operation, result } = await reply.json()
    assert.equal(operation.action, enabled ? 'providers.caller' : 'providers.revoke')
    assert.equal(operation.state, 'succeeded')
    assert.equal(operation.id, confirmations[revision - 1])
    assert.equal(result.enabled, enabled)
    assert.equal(result.revision, revision)
    assert.deepEqual({ ...read() }, { revision, enabled: Number(enabled), used: 0 })
    await group.getByText(caller + ' · 修订 ' + revision + ' · ' + (enabled ? '可用' : '已撤销'), { exact: true }).waitFor()
    assert.equal(confirmations.length, revision)
  }
  assert.equal(new Set(confirmations).size, last)
  assert.equal(server.calls.length, 0)
  assert.deepEqual(errors, [])
  console.log('B12 · ' + last + ' 次独立确认、目标修订和页面状态一致，模拟上游零次调用')
} finally {
  await target?.close()
  await hub?.close()
  await browser.close()
  await server.close()
}
