import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'

const examples = [
  ['request', 'filter-store', '请求转换'],
  ['privacy', 'filter-metadata', '隐私处理'],
  ['event', 'filter-events', '流式事件处理'],
]

// Only the locally built examples, installed into the disposable browser fixture.
export function installFilters(host, directory) {
  const program = (id) => join(directory, 'agentdrome-' + id)
  if (!examples.every(([, id]) => existsSync(program(id)))) return false
  for (const [stage, id] of examples) {
    host.json('plugin', 'install', program(id), '--trust')
    host.json('plugin', 'enable', id, '--apply')
    host.json('plugin', 'bind', 'gateway.filter.' + stage, id, '--app', 'codex', '--apply')
  }
  const status = host.json('invoke', 'proxy.status', '--app', 'codex').result
  assert.deepEqual(
    status.available_filters.map((f) => f.stage),
    examples.map(([stage]) => stage),
  )
  assert(!status.enabled)
  return true
}

export async function verifyFilters({
  page,
  panel,
  button,
  modal,
  status,
  preview,
  confirm,
  capture,
  dummy,
}) {
  const snapshot = () => status('codex').route
  const choose = (label) => panel.getByRole('checkbox', { name: 'Codex ' + label })
  const initial = snapshot()
  assert.equal(initial.filters, undefined)
  await panel.getByRole('button', { name: /可选处理阶段 · 全部关闭/ }).click()
  for (const [, , label] of [...examples].reverse()) {
    assert(!(await choose(label).isChecked()))
    await choose(label).check()
  }
  await page.setViewportSize({ width: 360, height: 800 })
  await capture('mobile-proxy-filters')
  await button('预览更新', panel).click()
  await preview()
  const approval = modal.getByRole('group', { name: '逐项核对原文访问授权' })
  await approval.waitFor()
  assert.equal(await approval.getByText(/2000 毫秒 · 超时或失败即中止/).count(), 3)
  assert(!(await modal.innerHTML()).includes(dummy))
  assert(await modal.locator('.modal-body').evaluate((el) => el.scrollWidth <= el.clientWidth + 1))
  await capture('mobile-proxy-filter-preview')
  for (const [, , label] of examples) {
    assert(await button('确认执行', modal).isDisabled())
    await approval.getByLabel('允许' + label + '插件读取原文').check()
  }
  assert.deepEqual(snapshot(), initial)
  await confirm()
  const applied = snapshot()
  assert.deepEqual(
    applied.filters.map((f) => [f.stage, f.id]),
    examples.map(([stage, id]) => [stage, id]),
  )
  for (const alt of applied.routing?.alternatives ?? []) assert.deepEqual(alt.route.filters, applied.filters)
  await panel.getByText('处理顺序 · 请求转换 → 隐私处理 → 流式事件处理', { exact: true }).waitFor()
  await capture('mobile-proxy-filter-applied')
  await page.setViewportSize({ width: 1366, height: 900 })
  await panel.getByRole('button', { name: /可选处理阶段 · 已选 3 项/ }).click()
  for (const [, , label] of examples) {
    assert(await choose(label).isChecked())
    await choose(label).uncheck()
  }
  await button('预览更新', panel).click()
  await preview()
  assert.equal(await approval.count(), 0)
  assert.deepEqual(snapshot(), applied)
  await confirm()
  const cleared = snapshot()
  assert.equal(cleared.filters, undefined)
  assert.deepEqual(cleared.routing?.selector, initial.routing?.selector)
  assert.equal(cleared.routing?.allow_retry, initial.routing?.allow_retry)
  for (const alt of cleared.routing?.alternatives ?? []) assert.equal(alt.route.filters, undefined)
  await panel.getByRole('button', { name: /可选处理阶段 · 全部关闭/ }).waitFor()
}
