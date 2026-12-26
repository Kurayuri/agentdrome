import assert from 'node:assert/strict'

// This profile has no model request authorization. Read the real local
// projection, and ensure looking at CLI examples never changes the host.
export async function verifyProbes({ page, capture, verifyMobileTables, hub }) {
  const before = hub.json('probes', 'status').result
  assert.deepEqual(before.jobs.map((job) => [job.kind, job.enabled]), [
    ['kicker', false],
    ['lmfpd', false],
  ])
  assert.deepEqual(before.history, [])
  const requests = []
  const observe = (request) => {
    if (!request.url().endsWith('/local') && !request.url().endsWith('/invoke')) return
    const data = request.postDataJSON()
    if (data.action === 'probes' || ['kicker.check', 'lmfpd.inspect'].includes(data.capability)) {
      requests.push(data)
    }
  }
  const area = page.getByRole('region', { name: '本机模型探测' })
  const desktop = page.viewportSize()
  page.on('request', observe)
  try {
    await area.getByRole('button', { name: /查看 Kicker 与 lmfpd/ }).click()
    await area.getByText('暂无探测记录').waitFor()
    assert.equal(await area.getByText('未授权', { exact: true }).count(), 2)
    assert.equal(await area.getByText('只读插件可用', { exact: true }).count(), 2)
    await area.getByText('本机终端操作说明').click()
    await area.getByLabel('查看命令示例').selectOption('lmfpd')
    await area.getByText(/^agentdrome probes arm lmfpd/).waitFor()
    await capture('probes')
    await page.setViewportSize({ width: 360, height: 800 })
    await verifyMobileTables()
    assert(await area.evaluate((el) =>
      el.scrollWidth <= el.clientWidth &&
      [...el.querySelectorAll('pre')].every((code) => code.scrollWidth <= code.clientWidth + 1),
    ), 'Local probe instructions must wrap at 360px')
    await capture('mobile-probes')
    await area.getByRole('button', { name: /收起/ }).click()
    assert.deepEqual(requests, [{ action: 'probes' }])
    assert.deepEqual(hub.json('probes', 'status').result, before)
  } finally {
    page.off('request', observe)
    await page.setViewportSize(desktop)
  }
}
