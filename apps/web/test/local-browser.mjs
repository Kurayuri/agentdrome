import assert from 'node:assert/strict'

// Uses the existing disposable Chromium profile. No user-service calls.
export async function verifyLocal({ page, button, modal, nav, capture, verifyMobileTables, hub, restart }) {
  await nav('本机设置')
  await page.getByText('配置本机索引').waitFor()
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
