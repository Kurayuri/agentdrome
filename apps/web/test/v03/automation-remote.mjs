// The desktop notification adapter is synthetic. The rest of the journey
// uses the hub console and target console with real origin-scoped sessions.
import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { arm, automation, read, subscription } from './automation-fixture.mjs'
import { management, openPairing, pairConsoles, prepareConsole, review, selectPermission, switchTarget } from './pairing-fixture.mjs'
import { selectTarget } from './refresh-fixture.mjs'

const step = label => console.log('[automation remote]', label)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ serviceWorkers: 'block', locale: 'zh-CN' })
const alerts = []
const running = []
const observations = []
context.on('console', msg => {
  if (msg.text().startsWith('desktop:')) alerts.push(msg.text())
})
await context.addInitScript(() => {
  window.Notification = class {
    static permission = 'default'
    static requestPermission() {
      if (!navigator.userActivation.isActive) throw new Error('No user gesture')
      this.permission = 'granted'
      console.log('desktop:granted')
      return Promise.resolve(this.permission)
    }
    constructor(title) { console.log('desktop:' + title) }
  }
})
try {
  const hub = await prepareConsole(context, { name: 'Hub', role: 'hub' })
  running.push(hub)
  const node = await subscription(context, 'node')
  running.push(node)
  const { page } = hub
  const { host } = node
  const grants = ['collection.read', 'collection.write', 'refresh.read', 'refresh.network', 'refresh.record',
    'notifications.read', 'probes.read', 'probes.check', 'probes.arm', 'probes.stop']
  await pairConsoles(hub, node, grants)
  page.on('response', response => {
    if (response.request().postData()?.includes('"action":"notifications.status"'))
      observations.push(response.status())
  })
  await switchTarget(page, node.name)
  let pane = await automation(page)
  assert.deepEqual(alerts, [])
  assert.deepEqual(observations, [])
  const center = management(page)
  const low = center.getByRole('checkbox', { name: '低额度', exact: true })
  await low.check()
  await center.getByText('浏览器已允许通知。', { exact: true }).waitFor()
  assert.deepEqual(alerts, ['desktop:granted'])
  step('A browser gesture opts in to one peer only. Polling does not collect quota.')
  assert.deepEqual(read(host, 'measurements'), [])
  await button(center, '用量与配额').click()
  const quota = center.getByRole('region', { name: '用量与配额', exact: true })
  await quota.getByRole('combobox', { name: '采集应用' }).selectOption('codex')
  writeFileSync(join(host.home, 'low'), '')
  await button(await selectTarget(quota), '刷新所选并入账').click()
  await review(page, { expected: ['联网并记录'] })
  const end = Date.now() + 8000
  while (alerts.length < 2 && Date.now() < end) await delay(100)
  assert.deepEqual(read(host, 'measurements'), ['quota'])
  assert.deepEqual(alerts, ['desktop:granted', 'desktop:Agentdrome · 低额度'])
  await button(center, '重新核对').click()
  await button(center, '采集计划').click()
  await center.getByLabel('读取会话用量', { exact: true }).check()
  await button(center, '预览采集计划').click()
  await review(page)
  await button(center, '暂停采集').waitFor()
  pane = await automation(page)
  await button(pane, 'lmfpd').click()
  await arm(page, pane)
  assert.equal(await button(pane, '按已授权计划检查一次').count(), 0)
  assert(observations.length >= 2 && observations.every(s => s === 200))
  assert.equal(alerts.length, 2)
  step('Repeated observations deduplicate. Scheduling does not grant manual spend.')
  async function delegate(enabled) {
    await openPairing(node.page)
    for (const permission of ['notifications.read', 'probes.arm']) {
      await selectPermission(node.page, permission, enabled)
    }
    await button(management(node.page), '预览委托变更').click()
    await review(node.page)
    await button(management(node.page), '预览委托变更').waitFor()
    await page.bringToFront()
    await button(center, '重新核对').click()
  }
  await delegate(false)
  await pane.getByText(/尚未授权/).waitFor()
  await center.getByText('目标未委托读取提醒状态。').first().waitFor()
  assert(observations.some(s => s === 403))
  await button(center, '采集计划').click()
  await button(center, '恢复采集').waitFor()
  const preserved = read(host, 'launches')
  await delegate(true)
  pane = await automation(page)
  await button(pane, 'lmfpd').click()
  await pane.getByText(/尚未授权/).waitFor()
  await low.uncheck()
  await button(center, '采集计划').click()
  await button(center, '恢复采集').waitFor()
  await switchTarget(page, hub.name)
  await automation(page)
  assert.equal(await low.isChecked(), false)
  step('A new grant cannot revive the previous schedules. Wait one complete scheduler tick.')
  await delay(16_000)
  assert.deepEqual(read(host, 'launches'), preserved)
  assert.deepEqual(read(host, 'measurements'), ['quota'])
  assert.equal(alerts.length, 2)
  step('PASS')
} finally {
  for (const machine of running.reverse()) await machine.close()
  await browser.close()
}
