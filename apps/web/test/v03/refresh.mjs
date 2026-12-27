// Linux Chromium with a real virtual passkey, installed plugins and isolated
// CLI fixtures. We only inspect durable evidence, never call a private RPC.
import assert from 'node:assert/strict'
import { writeFileSync, unlinkSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { prepareConsole, review } from './pairing-fixture.mjs'
import { calls, ledger, loseReply, state } from './operations-fixture.mjs'
import { count, panel, samples, selectTarget } from './refresh-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
let fixture
try {
  fixture = await prepareConsole(context, { role: 'standalone', name: 'Refresh' })
  const { page, host } = fixture
  const errors = []
  page.on('pageerror', e => errors.push(e.message))
  samples(host)
  const ui = await panel(page)
  const app = ui.getByRole('combobox', { name: '采集应用' })
  const receipt = ui.getByRole('status', { name: '本次回执' })
  const observations = ui.getByRole('region', { name: '配额观测' })
  const checks = (measurements, rows) => {
    assert.equal(calls(host), measurements, 'Unexpected network collector call count')
    assert.equal(count(host, 'quota'), rows, 'Unexpected number of recorded observations')
  }
  await observations.getByText('暂无已绑定的配额观测').waitFor()
  checks(0, 0)
  assert.equal(count(host, 'usage'), 0)
  console.log('Opening the panel makes no measurements and writes no samples')

  await button(ui, '扫描用量并入账').click()
  await review(page, { expected: ['Codex', '按现有游标', '不查询配额'], privateText: host.home })
  await receipt.getByText(/本次处理 1 条/).waitFor()
  const usage = ledger(host, 'usage', 'codex')
  assert.deepEqual([usage.input, usage.cache_read, usage.output], [17, 3, 4])
  await button(ui, '扫描用量并入账').click()
  await review(page)
  await receipt.getByText(/本次处理 0 条/).waitFor()
  assert.equal(count(host, 'usage'), 1)
  checks(0, 0)
  console.log('Manual scans advance the real cursor without double-counting')

  await app.selectOption('agy')
  const one = async () => button(await selectTarget(ui, { record: false }), '仅查询不入账').click()
  const record = async () => button(await selectTarget(ui), '刷新所选并入账').click()
  await one()
  await review(page, { cancel: true, expected: ['native:current', '不写入历史'] })
  checks(0, 0)
  await one()
  await review(page, { expected: ['native:current', '仅本次联网查询'] })
  await receipt.getByText(/单次查询结果/).waitFor()
  await receipt.getByText('已用 25%').waitFor()
  checks(1, 0)
  console.log('Directory, cancel and query-only requests leave the ledger unchanged')

  await record()
  await page.getByRole('dialog', { name: '核对管理操作' }).getByText('联网并记录').waitFor()
  writeFileSync(join(host.home, 'signed-out'), '')
  await review(page, { expected: ['联网并记录'] })
  await page.getByText(/操作未完成|预演.*变化|目标.*变化/).first().waitFor()
  checks(1, 0)
  unlinkSync(join(host.home, 'signed-out'))
  console.log('A changed login invalidates the approved binding before measurement')

  await record()
  await loseReply(page, host, 'confirm', () => review(page, { expected: ['联网并记录'] }))
  await observations.getByText('已用 25%').waitFor()
  checks(2, 1)
  const row = ledger(host, 'quota', 'agy')
  assert.equal(row.target_v2.id, 'native:current')
  assert.equal(row.status, 'ok')
  console.log('Lost confirmation reply is reconciled by ledger readback without replay')

  writeFileSync(join(host.home, 'throttled'), '')
  await record()
  await review(page)
  await observations.getByRole('table').getByText('请求受限', { exact: true }).waitFor()
  await observations.getByText('已用 25%').waitFor()
  await page.setViewportSize({ width: 390, height: 844 })
  const dialog = page.getByRole('dialog', { name: '管理中心', exact: true })
  assert(await dialog.evaluate(el => [el, el.querySelector('.management-body')].every(node =>
    node.scrollWidth <= node.clientWidth + 1)), 'Refresh panel overflows the mobile dialog')
  await page.setViewportSize({ width: 1280, height: 820 })
  checks(3, 2)
  await record()
  await review(page, { expected: ['退避，跳过'] })
  await receipt.getByText('等待重试').waitFor()
  checks(3, 2)
  assert(!(await ui.innerText()).includes('private-quota-error'))
  console.log('Last success survives failure, and backoff skips both network and ledger')

  unlinkSync(join(host.home, 'throttled'))
  await button(ui, '同步原生配额并入账').click()
  await review(page, { expected: ['执行时的当前原生登录', '可能联网'] })
  await receipt.getByText(/本次处理 1 条观测/).waitFor()
  await observations.getByText(/未绑定/).first().waitFor()
  checks(4, 3)
  const s = state(host)
  assert.equal(s.jobs.length, 0)
  assert.equal(s.schedule, null)
  assert.deepEqual(errors, [])
  console.log('Native sync records an unbound observation separately. Scheduler remains untouched.')
} finally {
  try { await fixture?.close() } finally { await browser.close() }
}
