// Two independently enrolled administrators race a legitimate second change
// against a pending receipt. Assertions use only a disposable ledger.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { checkHistory } from './handoff-fixture.mjs'
import { management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { open as plugins } from './plugins-fixture.mjs'
import { approved, click, ledger, merge, model, panel, reprice, save, snapshot, stage } from './pricing-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
const cleanup = []
let hub, target
try {
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  hub = await prepareConsole(context, { role: 'hub', name: 'Pricing hub' })
  target = await prepareConsole(context, { role: 'node', name: 'Pricing node' })
  const { page } = hub
  const { page: local, host } = target
  await pairConsoles(hub, target, approved)
  await switchTarget(page, target.name)
  const stale = async (expected, generation = false) => {
    await page.bringToFront()
    await review(page, { expected })
    await management(page).getByText(generation ? /目标或绑定已变化/ : /操作未完成/).waitFor()
  }
  const first = snapshot(fn => cleanup.push(fn))
  const second = snapshot(fn => cleanup.push(fn), 'd08-extra')
  await save(page)
  console.log('[pricing] Reject a stale import and allow a fresh review')
  await stage(page, first)
  await click(page, '预演合并账本')
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await stage(local, second)
  await merge(local, second)
  const before = ledger(host)
  assert.equal(before.length, 3)
  await stale([first.digest])
  assert.deepEqual(ledger(host), before)
  await merge(page, first)
  const all = ledger(host)
  assert.equal(all.length, 6)
  console.log('[pricing] Reject a new quote and a changed plugin generation')
  await reprice(page)
  await save(local, '5')
  await stale([model])
  assert.deepEqual(ledger(host), all)
  await reprice(page)
  await plugins(local, '已登记插件')
  const legacy = management(local).getByRole('article', { name: '插件 pricing', exact: true })
  await button(legacy, '停用插件').click()
  await review(local, { expected: ['pricing'] })
  await button(legacy, '启用插件').waitFor()
  await stale([model], true)
  assert.deepEqual(ledger(host), all)
  await button(management(page), '重新核对').click()
  await reprice(page)
  await review(page, { expected: [model, '10'] })
  await panel(page).getByText(/本页扫描 4 条 · 补齐 2 条/).waitFor()
  const adjusted = ledger(host)
  assert.equal(adjusted.filter(row => row.cost_usd === '5').length, 2)
  assert.equal(adjusted.filter(row => row.cost_usd === '7.25').length, 2)
  assert.equal(adjusted.filter(row => row.cost_kind === 'unknown').length, 2)
  for (const node of [host, hub.host]) checkHistory(node, [first.path, second.path, 'unrelated-private-column', model])
  assert.deepEqual(errors, [])
  console.log('[pricing] Stale ledger, quote and registry checks passed, no sensitive audit fields')
} finally {
  for (const clean of cleanup) clean()
  await target?.close()
  await hub?.close()
  await browser.close()
}
