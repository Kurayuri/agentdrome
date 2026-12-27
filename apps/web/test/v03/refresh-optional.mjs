// Exercise the real single-app collector, enabled through W09 in a disposable
// catalog. No application config, credentials or sessions come from the user.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, prepareConsole, review } from './pairing-fixture.mjs'
import { mutate, open, publish } from './plugins-fixture.mjs'
import { calls, ledger } from './operations-fixture.mjs'
import { count, panel, prepareOptional } from './refresh-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let fixture
try {
  fixture = await prepareConsole(await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' }),
    { role: 'standalone', name: 'Optional' })
  const { page, host } = fixture
  const item = prepareOptional(host)
  const before = await panel(page)
  await before.getByRole('combobox', { name: '采集应用' }).selectOption('claude')
  await before.getByText(/无可用绑定/).first().waitFor()
  assert(await button(before, '扫描用量并入账').isDisabled())
  await open(page)
  await button(management(page), '核对目录程序').click()
  await review(page, { expected: [item.sha256, 'test-catalog', 'usage-claude'] })
  await publish(page, item)
  await mutate(page, item, '启用插件')
  await closeManagement(page)
  const ui = await panel(page)
  await ui.getByRole('combobox', { name: '采集应用' }).selectOption('claude')
  await ui.getByText(/usage-claude.*单应用来源/).waitFor()
  assert.equal(count(host, 'usage'), 0)
  assert(await button(ui, '同步原生配额并入账').isDisabled())
  await button(ui, '扫描用量并入账').click()
  await review(page, { expected: ['usage-claude', '外部采集器', '不查询配额'], privateText: host.home })
  await ui.getByText(/本次处理 1 条/).waitFor()
  const result = ledger(host, 'usage', 'claude')
  assert.equal(result.input, 12)
  assert.equal(result.output, 7)
  assert(!JSON.stringify(result).includes('private-optional-content'))
  assert.equal(calls(host), 0)
  assert.equal(count(host, 'quota'), 0)
  console.log('Selected optional collector through W09. Only synthetic Claude usage entered the ledger.')
} finally {
  try { await fixture?.close() } finally { await browser.close() }
}
