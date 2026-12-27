// Exercise an actual five-minute verification boundary without changing the
// host lifetime, injecting identity data, or altering the browser clock.
import assert from 'node:assert/strict'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'
import { button, reauthenticate } from './identity-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { field, ledger, merge, model, panel, reprice, save, snapshot, stage } from './pricing-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const cleanup = []
let machine
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Pricing verification' })
  const { page, host } = machine
  await reauthenticate(page)
  const start = Date.now()
  const source = snapshot(fn => cleanup.push(fn))
  await save(page)
  await stage(page, source)
  await merge(page, source)
  const initial = ledger(host)
  assert.equal(initial[1].cost_kind, 'unknown')
  console.log('D08 · 等待管理员验证临近过期，使用临时账本')
  await delay(Math.max(0, start + 280_000 - Date.now()))
  await reprice(page)
  const modal = page.getByRole('dialog', { name: '核对管理操作' })
  const confirm = button(modal, '确认执行')
  await confirm.waitFor()
  assert(await confirm.isEnabled())
  await button(modal, '再次验证').waitFor({ timeout: 35_000 })
  assert(await confirm.isDisabled())
  assert.equal(await field(page, '历史模型').count(), 0)
  assert.deepEqual(ledger(host), initial)
  console.log('D08 · 验证到期后敏感表单已移除，须重新验证与确认')
  await review(page, { expected: [model, 'pricing.reprice'] })
  await management(page).getByText(/补齐历史明细的未知金额已完成/).waitFor()
  const after = ledger(host)
  assert.equal(after[1].cost_usd, '2')
  assert.deepEqual(after[0], initial[0])
  assert.deepEqual(after[2], initial[2])
  console.log('D08 · 确认后重新读取账本，已核实唯一补价记录')
  await panel(page).getByText(/本页扫描 2 条 · 补齐 1 条/).waitFor()
  console.log('D08 · 重新验证后显示新回执')
} finally {
  await machine?.close()
  await browser.close()
  for (const fn of cleanup) fn()
}
