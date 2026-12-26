import assert from 'node:assert/strict'

export async function verifySimulation({ page, hub, nav, button, capture, verifyMobileTables }) {
  await nav('分析看板')
  await page.getByRole('combobox', { name: '报表视图' }).selectOption('simulation')
  const run = button('运行离线比较')
  await run.waitFor()
  const calls = []
  const record = (request) => {
    if (new URL(request.url()).pathname === '/api/v1/invoke') calls.push(request.postDataJSON())
  }
  page.on('request', record)
  try {
    const section = (name) => page.getByRole('region', { name, exact: true })
    const table = (name) => section(name).locator('tbody tr')
    const cells = (name, index) => table(name).nth(index).locator('td').allTextContents()
    const compare = async (app) => {
      await run.click()
      await table('策略对照').first().waitFor()
      const latest = calls.at(-1)
      assert.equal(latest.app, app)
      assert.equal(latest.capability, 'simulation.compare')
      assert.equal(latest.expected_plugin, 'simulation')
      const report = hub.json(
        'invoke',
        latest.capability,
        '--app',
        app,
        '--input',
        JSON.stringify(latest.input),
      ).result
      assert.equal(report.network, false)
      for (const [i, p] of report.policies.entries()) {
        assert.deepEqual(await cells('策略对照', i), [
          ['固定', '有序', '自适应'][i],
          p.selected + ' / ' + p.stopped,
          String(p.switches),
          p.estimated_usd,
          String(p.unknown_requests),
          p.over_quota_requests + ' / ' + p.unknown_quota_requests,
        ])
      }
      return report.policies.map((p) => p.decisions.map((d) => d.provider_id))
    }
    assert.deepEqual(await compare('codex'), [
      [1, 1],
      [2, 2],
      [3, 2],
    ])
    assert.deepEqual((await cells('策略对照', 2)).slice(2, 5), ['1', '0.00015', '1'])
    assert.equal((await cells('候选依据', 2))[3], '125')
    await page.getByRole('combobox', { name: '合成请求' }).selectOption('1')
    assert.deepEqual((await cells('候选依据', 2)).slice(1, 4), ['未选中', '本次余量不足', '0'])
    await button('看固定候选').click()
    assert.equal((await cells('候选依据', 0))[1], '选中')
    await button('看自适应候选').click()
    await capture('simulation')
    const desktop = page.viewportSize()
    await page.setViewportSize({ width: 360, height: 800 })
    await verifyMobileTables()
    await capture('simulation-mobile')
    await page.setViewportSize(desktop)
    await page.getByLabel('候选 3 的初始余量').fill('250')
    assert.equal(await section('策略对照').count(), 0)
    await page.getByLabel(/补齐候选 3 单价/).check()
    assert.deepEqual(await compare('codex'), [
      [1, 1],
      [2, 2],
      [3, 3],
    ])
    assert.deepEqual((await cells('策略对照', 2)).slice(2, 5), ['0', '0.00055', '0'])
    await page.getByRole('combobox', { name: '目标应用' }).selectOption('agy')
    assert.equal(await section('策略对照').count(), 0)
    assert.deepEqual(await compare('agy'), [
      [1, 1],
      [2, 2],
      [3, 2],
    ])
    assert.equal(calls.at(-1).input.requests[0].protocol, 'gemini')
    await button('编辑完整样本').click()
    const custom = page.getByLabel('合成样本 JSON')
    await custom.fill('{')
    await run.click()
    await page.getByText('无法解析样本 JSON。').waitFor()
    await custom.fill('{"prompt":"synthetic"}')
    await run.click()
    await page.getByText(/出现未声明字段/).waitFor()
    assert.deepEqual(
      calls.map((c) => c.capability),
      Array(3).fill('simulation.compare'),
    )
  } finally {
    page.off('request', record)
  }
}
