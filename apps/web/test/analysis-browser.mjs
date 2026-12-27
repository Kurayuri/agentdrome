import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'

export async function verifyAnalysis({
  page,
  hub,
  nav,
  button,
  modal,
  billing,
  capture,
  verifyMobileTables,
}) {
  const examples = process.env.AGENTDROME_TEST_EXAMPLES || resolve(import.meta.dirname, '../../../examples')
  hub.json('plugin', 'install', join(examples, 'sample-dashboard/plugin.py'), '--trust')
  hub.json('plugin', 'enable', 'sample-dashboard', '--apply')
  const calls = new Set()
  const record = (r) => {
    if (new URL(r.url()).pathname === '/api/v1/invoke') calls.add(r.postDataJSON().capability)
  }
  await button('刷新').click()
  await button('刷新').waitFor()
  page.on('request', record)
  const shortcut = page.getByRole('navigation').getByRole('link', { name: '流量简报', exact: true })
  await shortcut.click()
  await page.getByRole('heading', { level: 1, name: '流量简报' }).waitFor()
  await page.getByRole('heading', { name: '本期流量' }).waitFor()
  await capture('plugin-entry')
  await nav('分析看板')
  const selector = page.getByRole('combobox', { name: '报表视图' })
  const info = page.locator('.reports > .report-query pre')
  async function reference(name) {
    const input = JSON.parse(await info.textContent())
    assert(input.from < input.to)
    return hub.json('invoke', name, '--input', JSON.stringify(input)).result
  }
  const model = page.getByRole('row').filter({ hasText: 'sample-model' })
  await model.first().waitFor()
  const report = await reference('analysis.usage')
  assert.equal(report.total.requests, 1)
  assert.equal(report.groups[0].label, 'sample-model')
  assert.equal(await page.locator('.report-cards dd').first().textContent(), '1')
  await page.locator('.report-calendar button:enabled').first().waitFor()
  await page.locator('.report-drill td').first().waitFor()
  await capture('analysis')
  await page.setViewportSize({ width: 360, height: 780 })
  await verifyMobileTables()
  await capture('mobile-analysis')
  await page.setViewportSize({ width: 1366, height: 900 })
  await page.getByLabel('趋势粒度').selectOption('hour')
  await page.getByLabel('趋势指标').selectOption('cost')
  await page.locator('.report-calendar button:enabled').first().click()
  await button('返回报表范围').waitFor()
  await button('详情', page.locator('.report-drill')).click()
  await modal.getByText('计量明细').waitFor()
  await button('关闭', modal).click()
  await page.getByLabel('分组方式').selectOption('node')
  await page.getByRole('heading', { name: '跨机费用对比' }).waitFor()
  await page.getByLabel('分组方式').selectOption('model')
  await button('展示规则').click()
  await button('添加模型映射', modal).click()
  await modal.getByLabel('归类后的模型名').fill('sample-model')
  await modal.getByLabel('显示名').fill('报表试算')
  await button('应用规则', modal).click()
  await page.getByText('报表试算', { exact: true }).waitFor()
  const projected = await reference('analysis.usage')
  assert.deepEqual(projected.total, report.total)
  assert.equal(projected.groups[0].label, '报表试算')
  await button('原始分组（1）').click()
  await button('sample-model', modal).click()
  await page.getByRole('heading', { name: '请求记录 · sample-model' }).waitFor()
  await button('与原始分组对比').click()
  await page.getByText('原始精确分组', { exact: true }).waitFor()
  assert.deepEqual((await reference('analysis.usage')).groups, report.groups)
  await button('展示规则').click()
  await button('恢复默认', modal).click()
  await selector.selectOption('performance')
  await page.getByRole('heading', { name: '性能对比' }).waitFor()
  await model.first().waitFor()
  await capture('performance')
  await selector.selectOption('quota')
  await page.getByRole('heading', { name: '周期对比' }).waitFor()
  await page
    .getByText(/不预测/)
    .first()
    .waitFor()
  const quota = await reference('analysis.quota')
  assert(quota.series.some((s) => s.points.some((p) => p.remaining === 37.5)))
  await capture('cycles')
  await selector.selectOption({ label: '流量简报 · sample-dashboard' })
  await page.getByRole('heading', { name: '本期流量' }).waitFor()
  const brief = await reference('telemetry.summary')
  assert.equal(brief.requests, report.total.requests)
  assert.equal(brief.input, report.total.input)
  assert.equal(await page.locator('.report-cards dd').nth(1).textContent(), String(brief.input))
  await page.locator('.report-bars meter').first().waitFor()
  await capture('sample-dashboard')
  await page.locator('.report-detail-links button').first().click()
  await modal.getByText('分组详情').waitFor()
  await modal.getByText('sample-model', { exact: true }).waitFor()
  await button('关闭', modal).click()
  await selector.selectOption({ label: '逐笔费用 · sample-dashboard' })
  await page.getByRole('heading', { name: '请求及汇总' }).waitFor()
  const rows = await reference('telemetry.history')
  assert.deepEqual(
    rows.records.map((r) => r.model),
    ['sample-model'],
  )
  await model.first().waitFor()
  hub.json('plugin', 'disable', 'sample-dashboard', '--apply')
  hub.json('plugin', 'uninstall', 'sample-dashboard', '--apply')
  await button('刷新').click()
  await page.getByText(/先前选择的报表已停用/).waitFor()
  assert.equal(await shortcut.count(), 0)
  await page.getByRole('heading', { name: '用量趋势' }).waitFor()
  assert.equal((await reference('analysis.usage')).total.requests, report.total.requests)
  page.off('request', record)
  assert.equal(billing.requests, 1)
  assert.deepEqual([...calls].sort(), [
    'analysis.quota',
    'analysis.usage',
    'telemetry.history',
    'telemetry.summary',
  ])
}
