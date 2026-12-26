import assert from 'node:assert/strict'

// Uses the existing disposable Chromium profile. No user-service calls.
export async function verifyLocal({ page, button, modal, nav, capture, verifyMobileTables, hub, restart }) {
  const checked = []
  const observe = (request) => {
    if (!request.url().endsWith('/invoke')) return
    const payload = request.postDataJSON()
    if (payload.capability === 'runtime.diagnostics') checked.push(payload.app)
  }
  page.on('request', observe)
  await nav('Agent 实例')
  await button('检查共享配置').waitFor()
  assert.deepEqual(checked, [])
  await button('检查共享配置').click()
  await modal.getByText('mcp_oauth_refresh_coordination', { exact: true }).waitFor()
  await modal.getByText(/未能连接运行中的本机 daemon/).waitFor()
  await capture('native-codex')
  await page.setViewportSize({ width: 360, height: 800 })
  await verifyMobileTables()
  await capture('mobile-native-codex')
  await button('关闭窗口', modal).click()
  await button('检查 Hub 与文件槽位').click()
  await modal.getByText(/未读取登录文件内容或访问钥匙串/).waitFor()
  await verifyMobileTables()
  await capture('mobile-native-agy')
  await page.setViewportSize({ width: 1366, height: 900 })
  await capture('native-agy')
  await button('关闭窗口', modal).click()
  assert.deepEqual(checked, ['codex', 'agy'])
  page.off('request', observe)
  await nav('本机设置')
  await page.getByText('配置本机索引').waitFor()
  const source = hub.json('invoke', 'telemetry.sources').result
  const sample = source.items.find((row) => row.app === 'codex' && row.channel === 'sessions')
  assert(sample?.detail_rows > 0)
  const delivery = page.getByRole('region', { name: '本机数据维护' })
  await delivery.getByRole('button', { name: /查看投递与来源/ }).click()
  await delivery.getByLabel('投递应用').selectOption('agy')
  await delivery
    .getByText(/指定配额 · /)
    .first()
    .waitFor()
  const agyQuota = delivery.getByText('Antigravity · 配额', { exact: true }).first()
  await agyQuota.waitFor()
  await delivery.getByLabel('来源节点 ID').fill(sample.node)
  await delivery.getByLabel('来源应用 ID').fill(sample.app)
  await button('查询来源', delivery).click()
  await agyQuota.waitFor({ state: 'detached' })
  await delivery.getByText(sample.source, { exact: true }).first().waitFor()
  await capture('delivery')
  await page.setViewportSize({ width: 360, height: 800 })
  await verifyMobileTables()
  await capture('mobile-delivery')
  await page.setViewportSize({ width: 1366, height: 900 })
  assert.equal(hub.json('invoke', 'telemetry.sources').result.stamp, source.stamp)
  await delivery.getByRole('button', { name: /收起/ }).click()
  const before = hub.json('collection', 'status').result
  assert.equal(before.configured, false)
  assert.equal(await page.locator('input[name=quota]').isChecked(), false)
  await page.locator('input[name=usage]').check()
  await page.locator('input[name=seconds]').fill('3600')
  await button('预览采集设置').click()
  await modal.getByText(/仅本机用量/).waitFor()
  assert.equal(hub.json('collection', 'status').result.configured, false)
  await button('确认执行', modal).click()
  await page.getByText(/采集设置已保存/).waitFor()
  assert.deepEqual(hub.json('collection', 'status').result.effective, {
    usage: true,
    quota: false,
    seconds: 3600,
  })
  await page.getByLabel('设备名称').fill('Studio Chromium')
  await button('记住此浏览器').click()
  await modal.getByText(/Studio Chromium.*7 天/).waitFor()
  assert.equal(hub.json('session', 'list').result.devices.length, 0)
  await button('确认执行', modal).click()
  await page.getByText('已记住此浏览器').waitFor()
  assert(
    await page.evaluate(
      () =>
        !sessionStorage.getItem('agentdrome.token') &&
        !localStorage.getItem('agentdrome.token') &&
        Boolean(localStorage.getItem('agentdrome.device')) &&
        !document.cookie.includes('ad_device_'),
    ),
  )
  assert.equal(hub.json('session', 'list').result.devices.length, 1)
  await capture('settings')
  await page.setViewportSize({ width: 360, height: 800 })
  await verifyMobileTables()
  await capture('mobile-settings')
  await page.setViewportSize({ width: 1366, height: 900 })
  await restart()
  await page.reload()
  await page.getByText('已记住此浏览器').waitFor()
  assert.equal(await page.locator('input[name=usage]').isChecked(), true)
  await button('撤销').click()
  await button('确认执行', modal).click()
  await page.getByText('连接控制台').waitFor()
  assert.equal(hub.json('session', 'list').result.devices.length, 0)
  assert(await page.evaluate(() => !localStorage.getItem('agentdrome.device')))
  await page.reload()
  await page.getByText('连接控制台').waitFor()
}
