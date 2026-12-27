// A separate failure case, preserving the uninterrupted W16 four-host run.
// Switch a real paired node between two disposable hubs via Web only.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { inspect, state } from './acceptance/evidence.mjs'
import { samples, usageFile } from './acceptance/refresh.mjs'
import { button } from './identity-fixture.mjs'
import { ledger, pane, scan } from './ledger-fixture.mjs'
import { closeManagement, management, openPairing, pairConsoles, peerCard, prepareConsole, selectPermission,
  review, switchTarget } from './pairing-fixture.mjs'
import { until } from './services-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  async function setup(role, name) {
    const machine = await prepareConsole(context, { role, name })
    machines.push(machine)
    return machine
  }
  const first = await setup('hub', 'Source hub')
  const next = await setup('hub', 'Second hub')
  const target = await setup('node', 'Delivery node')
  const { host, page } = target
  const outbox = () => inspect(host, 'data/sync/delivery.db',
    "SELECT id,hub_id,body FROM outbox WHERE app='codex' AND lane='usage' ORDER BY id")
  const numbers = machine => samples(machine.host, 'usage', 'codex')
    .filter(row => row.metric.usage.model === 'offline-ledger').map(row => row.metric.usage.input)
  const collect = async n => {
    usageFile(host, 'offline-' + n, new Date().toISOString(), n, 'offline-ledger')
    await page.bringToFront()
    await scan(page)
  }

  await pairConsoles(first, target, ['ledger.read', 'ledger.archives', 'ledger.backup'])
  await switchTarget(first.page, target.name)
  const before = await ledger(first.page)
  await before.getByLabel('备份名').fill('denied-file')
  await button(before, '创建完整备份').click()
  await first.page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await openPairing(page)
  const pairing = management(page)
  for (const name of ['ledger.read', 'ledger.compact', 'ledger.purge', 'ledger.retry']) {
    const option = pairing.locator('.pair-choice').filter({ hasText: name })
    if (name !== 'ledger.read') await option.getByText('按应用授权（全部实例）').waitFor()
    assert.equal(await option.getByText('按应用和实例授权').count(), 0)
  }
  await selectPermission(page, 'ledger.backup', false)
  await button(pairing, '预览委托变更').click()
  await review(page, { expected: ['ledger.backup'] })
  await pairing.getByText(/已完成/).first().waitFor()
  await closeManagement(page)
  await first.page.bringToFront()
  await review(first.page, { expected: ['denied-file.jsonl'] })
  await management(first.page).getByRole('alert').first().waitFor()
  assert(!existsSync(join(host.state, 'data/telemetry/backups/denied-file.jsonl')))
  console.log('PASS · A revoked permission invalidated the pending backup before any file was created.')
  const binding = state(target, 'management.delegation.v1').destination
  assert(binding.startsWith(state(first, 'identity').id + ':'))
  await first.host.stop()
  await collect(21)
  assert.equal(outbox().length, 1)
  assert.equal(outbox()[0].hub_id, binding)
  const local = await ledger(page)
  await pane(local, '投递与隔离')
  await local.getByText('1 批待传', { exact: true }).waitFor()
  await closeManagement(page)
  await first.host.start()
  await until(() => outbox().length === 0 && numbers(first)[0] === 21, 'Original peer did not receive its batch')
  assert.deepEqual(numbers(first), [21])
  console.log('PASS · Original hub reconnected. One offline batch delivered automatically.')

  await first.host.stop()
  await collect(25)
  const paused = outbox()
  assert.equal(paused.length, 1)
  assert.equal(paused[0].hub_id, binding)
  await openPairing(page)
  const owner = peerCard(page, first.name)
  await owner.getByText('离线', { exact: true }).waitFor()
  await button(owner, '解除配对').click()
  await review(page, { expected: [first.name] })
  await owner.waitFor({ state: 'hidden' })
  await closeManagement(page)
  await pairConsoles(next, target, ['ledger.read:codex','ledger.compact:agy','ledger.retry:agy'])
  assert.notEqual(state(target, 'management.delegation.v1').destination, binding)
  await switchTarget(next.page, target.name)
  const remote = await ledger(next.page)
  assert.equal(await button(remote, '备份与恢复').count(), 0)
  await pane(remote, '来源与维护')
  assert.equal(await remote.getByRole('combobox', { name: '账本应用' }).locator('option').count(), 1)
  await remote.getByText(/当前委托未开放压缩或清理/).waitFor()
  assert.equal(await button(remote, '预演账本维护').count(), 0)
  await pane(remote, '投递与隔离')
  await remote.getByText(/暂停 1 批（原中心未连接或已更换）/).waitFor()
  await remote.getByText('等待原配对恢复', { exact: true }).waitFor()
  assert.deepEqual(outbox(), paused)
  await collect(31)
  await until(() => numbers(next)[0] === 31 && outbox().length === 1, 'New batch did not reach its intended hub')
  assert.deepEqual(numbers(first), [21])
  assert.deepEqual(numbers(next), [31])
  assert.deepEqual(outbox(), paused)
  console.log('PASS · Old batch still bound to original peer. Only the new batch reached the new hub.')
} finally {
  for (const machine of machines.reverse()) await machine.close()
  await browser.close()
}
