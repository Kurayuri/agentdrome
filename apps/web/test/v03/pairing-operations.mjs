// W03/W04 via a live, delegated peer. All control operations are browser
// actions. The CDP fault only drops a response to one approved write.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { loseReply, operation, state } from './operations-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles,
  peerCard, prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'

const step = message => console.log('W03/W04 remote · ' + message)
const modal = page => page.getByRole('dialog', { name: '核对管理操作' })

async function preview(page, seconds) {
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '采集计划').click()
  await panel.getByLabel('采集间隔（秒）').fill(String(seconds))
  await button(panel, '预览采集计划').click()
  const caption = await modal(page).getByText(/^操作 ID /).innerText()
  const id = /^操作 ID ([0-9a-f-]{36})$/.exec(caption)?.[1]
  assert(id, 'Target must issue a durable operation ID')
  return id
}

async function findRecord(page, id, label) {
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill(id)
  await button(panel, '查询操作').click()
  await panel.getByText('操作 ID · ' + id, { exact: true }).waitFor()
  await panel.getByText(label, { exact: true }).waitFor()
}

async function exercise(hub, peer) {
  const { page } = hub
  const panel = management(page)
  const confirmations = []
  page.on('request', request => {
    if (request.url() !== hub.host.origin + '/api/v1/management') return
    const command = request.postDataJSON()?.command
    if (command?.type === 'confirm') confirmations.push(command.id)
  })
  await switchTarget(page, peer.name)
  step('The target commits once, the browser loses the receipt and checks by ID')
  const saved = await preview(page, 691)
  await loseReply(page, hub.host, 'confirm', async () => {
    await button(modal(page), '确认执行').click()
    await panel.getByText(/结果未知/).first().waitFor()
  })
  await findRecord(page, saved, '已完成')
  await button(panel, '核对当前采集计划').click()
  await panel.getByText(/修订 1 · 读取于/).waitFor()
  operation(peer.host, saved, 'succeeded', ['preview', 'started', 'ok'])
  assert.deepEqual(state(peer.host).schedule.saved, { usage: false, quota: false, seconds: 691 })
  assert.deepEqual(confirmations, [saved])

  step('The operator closes a draft without confirmation and cancels it by ID')
  const pending = await preview(page, 692)
  await page.reload()
  await switchTarget(page, peer.name)
  await findRecord(page, pending, '等待确认')
  await button(panel, '取消预演').click()
  await panel.getByText('已取消', { exact: true }).waitFor()
  operation(peer.host, pending, 'cancelled', ['preview', 'cancelled'])
  assert.equal(state(peer.host).schedule.revision, 1)
  assert.deepEqual(confirmations, [saved])

  step('A peer disappears after preview, reconnects, and reports the draft as expired')
  const interrupted = await preview(page, 693)
  await peer.host.stop('SIGKILL')
  await page.reload()
  await openPairing(page)
  await peerCard(page, peer.name).getByText('离线', { exact: true }).waitFor()
  await peerCard(page, peer.name).getByText(/最后在线/).waitFor()
  await peer.host.start()
  await peerCard(page, peer.name).getByText('在线', { exact: true }).waitFor()
  await closeManagement(page)
  await switchTarget(page, peer.name)
  await findRecord(page, interrupted, '预演过期')
  operation(peer.host, interrupted, 'expired')
  await findRecord(page, saved, '已完成')
  assert.equal(state(peer.host).schedule.revision, 1)
  assert.deepEqual(confirmations, [saved])

  step('Changing the delegated scope invalidates an outstanding remote approval')
  const revoked = await preview(page, 694)
  await peer.page.bringToFront()
  await peer.page.reload()
  await button(peer.page, '使用通行密钥登录').click()
  await openPairing(peer.page)
  await selectPermission(peer.page, 'collection.write', false)
  await button(management(peer.page), '预览委托变更').click()
  await review(peer.page)
  await management(peer.page).getByText(/已完成/).first().waitFor()
  await page.bringToFront()
  await review(page)
  await panel.getByRole('alert').first().waitFor()
  await panel.getByText('当前只能查看采集计划。').waitFor()
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill(revoked)
  await button(panel, '查询操作').click()
  await panel.getByRole('alert').filter({ hasText: /无权|权限/ }).waitFor()
  const result = state(peer.host)
  assert.equal(result.schedule.revision, 1)
  assert.equal(result.schedule.saved.seconds, 691)
  assert.equal(result.operations.filter(row => row.action === 'collection.schedule' && row.state === 'succeeded').length, 1)
  assert.deepEqual(confirmations, [saved, revoked])
  assert(!state(hub.host).schedule, 'Hub schedule must be untouched')
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  const hub = await prepareConsole(context, { role: 'hub', name: 'Operations hub' })
  machines.push(hub)
  const node = await prepareConsole(context, { name: 'Operations node' })
  machines.push(node)
  await pairConsoles(hub, node, ['collection.read', 'collection.write'])
  await exercise(hub, node)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(machines.map(item => item.close()))
  await browser.close()
}
