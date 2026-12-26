import assert from 'node:assert/strict'

export async function verifyQuota({
  page,
  hub,
  modal,
  billing,
  button,
  preview,
  confirm,
  capture,
  verifyMobileTables,
}) {
  await page.getByLabel('筛选应用', { exact: true }).selectOption('agy')
  const group = page.getByRole('region', { name: 'Antigravity 配额目标' })
  const target = group.getByRole('row').filter({ hasText: '开发环境' })
  const catalog = hub.json('quota', 'targets', '--app', 'agy').result.targets
  const provider = catalog.find((t) => t.provider_name === '开发环境')
  assert.equal(provider.kind, 'balance')
  assert.equal(provider.available, true)
  await target.getByText('就绪', { exact: true }).waitFor()
  await button('仅查询', target).click()
  await preview()
  await modal.getByText(provider.id, { exact: true }).waitFor()
  await button('取消', modal).click()
  await target.getByRole('checkbox').check()
  await button('刷新并入账（1/16）', group).click()
  await preview()
  await modal.getByText(provider.revision, { exact: true }).waitFor()
  assert.equal(billing.requests, 0)
  await capture('quota-preview')
  await confirm()
  const panel = page.locator('.quota-panel')
  await panel.getByText('剩余 37.5 CNY', { exact: true }).waitFor()
  const results = hub.json('quota', 'status', '--target-id', provider.id).result
  assert.equal(results.total, 1)
  assert.equal(results.items[0].target_v2.revision, provider.revision)
  await page.getByLabel('筛选来源节点', { exact: true }).selectOption(hub.id)
  await panel.getByLabel('配额账号').fill(provider.account_ref)
  await panel.getByLabel('配额供应商').fill(provider.provider_ref)
  await panel.getByLabel('目标 ID').fill(provider.id)
  await button('筛选配额', panel).click()
  await panel.getByText('剩余 37.5 CNY', { exact: true }).waitFor()
  await button('刷新').click()
  await panel.getByText('1 个目标 · 1 个额度池').waitFor()
  assert.equal(billing.requests, 1)
  await capture('quota')
  await page.setViewportSize({ width: 360, height: 780 })
  await verifyMobileTables()
  await capture('mobile-quota')
  await page.setViewportSize({ width: 1366, height: 900 })
}
