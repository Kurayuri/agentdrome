// Give the hub independent explicit permissions on a real delegated peer.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, openPairing, pairConsoles, selectPermission,
  prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { calls, ledger } from './operations-fixture.mjs'
import { count, panel, samples, selectTarget } from './refresh-fixture.mjs'
import { until } from './services-fixture.mjs'

async function network(page, add) {
  await openPairing(page)
  const ui = management(page)
  await ui.getByRole('searchbox', { name: '搜索可委托的操作' }).fill('refresh.network')
  const option = ui.locator('.pair-choice').filter({ hasText: 'refresh.network' })
  if (add) await option.getByText('按应用授权（全部实例）').waitFor()
  assert.equal(await option.getByText('按应用和实例授权').count(), 0)
  if (add) await selectPermission(page, 'refresh.network:agy')
  else await button(option, '移除范围 refresh.network:agy').click()
  await button(ui, '预览委托变更').click()
  await review(page, { expected: ['refresh.read', 'refresh.record'] })
  await ui.getByText(/已完成/).first().waitFor()
  await closeManagement(page)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const hub = await prepareConsole(context, { role: 'hub', name: 'Refresh hub' })
  machines.push(hub)
  const target = await prepareConsole(context, { name: 'Refresh node' })
  machines.push(target)
  const { page } = hub
  samples(target.host)
  await pairConsoles(hub, target, ['refresh.read', 'refresh.record'])
  await switchTarget(page, target.name)

  const ui = await panel(page)
  const app = ui.getByRole('combobox', { name: '采集应用' })
  await app.selectOption('agy')
  const catalog = await selectTarget(ui, { record: false })
  assert(await button(catalog, '仅查询不入账').isDisabled())
  assert(await button(catalog, '刷新所选并入账').isDisabled())
  assert(await button(ui, '同步原生配额并入账').isDisabled())
  assert.equal(calls(target.host), 0)
  await closeManagement(page)
  console.log('A ledger grant alone does not permit network requests')

  await network(target.page, true)
  await page.bringToFront()
  await panel(page)
  await button(ui, '同步原生配额并入账').waitFor()
  assert(await button(ui, '扫描用量并入账').isDisabled())
  assert(await button(ui, '同步原生配额并入账').isDisabled())
  await ui.getByText(/所选应用包含全部实例/).waitFor()
  await app.selectOption('agy')
  await button(await selectTarget(ui), '刷新所选并入账').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).getByText('联网并记录').waitFor()
  await network(target.page, false)
  await page.bringToFront()
  await review(page)
  await management(page).getByRole('alert').first().waitFor()
  assert.equal(calls(target.host), 0)
  assert.equal(count(target.host, 'quota'), 0)
  await closeManagement(page)
  console.log('An app-wide network grant cannot scan or cross apps. Revocation invalidates the pending review.')

  await network(target.page, true)
  await page.bringToFront()
  await panel(page)
  await app.selectOption('agy')
  await button(await selectTarget(ui), '刷新所选并入账').click()
  await review(page, { expected: [target.name, '按现有配对加入待传队列'] })
  await ui.getByRole('region', { name: '配额观测' }).getByText('已用 25%').waitFor()
  assert.equal(calls(target.host), 1)
  assert.equal(ledger(target.host, 'quota', 'agy').target_v2.id, 'native:current')
  await switchTarget(page, hub.name)
  await panel(page)
  await app.selectOption('agy')
  const source = ui.getByRole('combobox', { name: '账本来源' })
  await source.selectOption({ index: 1 })
  // Upload is asynchronous. Read back explicitly after the independent
  // ledger evidence is visible instead of relying on a foreground refetch.
  await until(() => count(hub.host, 'quota') === 1, 'Node did not deliver its observation')
  await button(ui, '回读本地记录').click()
  await ui.getByRole('region', { name: '配额观测' }).getByText('已用 25%').waitFor({ timeout: 20000 })
  assert.equal(count(hub.host, 'quota'), 1)
  assert.equal(calls(target.host), 1)
  console.log('The paired hub displays the original node as the source of exactly one observation')
} finally {
  try { await Promise.all(machines.map(m => m.close())) } finally { await browser.close() }
}
