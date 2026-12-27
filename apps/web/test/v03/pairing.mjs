// W05. One browser session, one fresh hub and two initially unpaired nodes.
// The database is only opened read-only to cross-check visible results.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, issueInvitation, management, openPairing, pairConsoles,
  peerCard, prepareConsole, requestJoin, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'

const step = message => console.log('W05 · ' + message)

function inspect(machine, key) {
  const db = new DatabaseSync(join(machine.host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const row = db.prepare('SELECT v FROM kv WHERE k = ?').get(key)
    return row && JSON.parse(row.v)
  } finally {
    db.close()
  }
}
const peers = machine => inspect(machine, 'paired') ?? []
const grant = machine => inspect(machine, 'management.delegation.v1')?.scopes ?? []
const schedule = machine => inspect(machine, 'collection.schedule.v1')
const endpoint = machine => readFileSync(join(machine.host.state, 'endpoint.json'), 'utf8')
const fingerprint = peer => createHash('sha256').update(Buffer.from(peer.identity.certificate, 'base64')).digest('hex')

async function matchIds(hub, node) {
  const [owner] = peers(node)
  const target = peers(hub).find(peer => peer.identity.name === node.name)
  assert(target && owner)
  assert.equal(owner.identity.id, inspect(hub, 'identity').id)
  assert.equal(target.identity.id, inspect(node, 'identity').id)
  assert.equal(inspect(node, 'management.delegation.v1').destination, owner.identity.id + ':' + fingerprint(owner))
  await openPairing(hub.page)
  assert.equal(await peerCard(hub.page, node.name).locator('code').innerText(), fingerprint(target))
  await closeManagement(hub.page)
}

function verifyHistory(machine, secrets) {
  const db = new DatabaseSync(join(machine.host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const audit = db.prepare('SELECT entry FROM audit').all()
    const journal = db.prepare("SELECT v FROM kv WHERE k LIKE 'management.%'").all()
    const text = JSON.stringify({ audit, journal })
    assert(audit.length && journal.length)
    for (const secret of secrets) assert(!text.includes(secret), 'An invitation leaked into persistent history')
    assert(!text.includes('admin.') && !text.includes('ad_admin_'), 'Unexpected browser secret in history')
  } finally {
    db.close()
  }
}

async function checkMobile(page) {
  const current = page.viewportSize()
  await page.setViewportSize({ width: 360, height: 800 })
  const panel = management(page)
  const fits = await panel.evaluate(element => {
    const bounds = element.getBoundingClientRect()
    return bounds.left >= 0 && bounds.right <= innerWidth &&
      [element, ...element.querySelectorAll('.modal-body, .pair-layout, .pair-card, .pair-options')]
        .every(item => item.scrollWidth <= item.clientWidth + 1)
  })
  assert(fits, 'Pairing should fit the narrow screen without horizontal scrolling')
  await page.setViewportSize(current)
}

async function cancellation(hub, node) {
  const code = await issueInvitation(hub.page)
  const main = management(hub.page)
  await checkMobile(hub.page)
  await button(main, '复制邀请码').click()
  await main.getByRole('status').filter({ hasText: /已复制|手动复制/ }).waitFor()
  await requestJoin(node.page, code, [], [hub.name], true)
  await checkMobile(node.page)
  assert.deepEqual(peers(node), [])
  assert.deepEqual(peers(hub), [])
  await hub.page.bringToFront()
  await button(main, '取消邀请').click()
  await review(hub.page)
  await main.getByLabel('一次性邀请码').waitFor({ state: 'hidden' })
  await main.getByText(/历史邀请/).waitFor()
  await closeManagement(node.page)
  await closeManagement(hub.page)
  return code
}

async function cancelPending(hub, node, operator) {
  const code = await issueInvitation(hub.page)
  await requestJoin(node.page, code, ['collection.write'], [hub.name, 'collection.write'])
  const pending = [hub, node].map(({ page }) =>
    management(page).getByRole('article').filter({ hasText: '等待中心核准' }))
  for (const card of pending) await card.waitFor()
  await operator.page.bringToFront()
  await button(management(operator.page), '取消邀请').click()
  await review(operator.page)
  for (const card of pending) await card.waitFor({ state: 'hidden' })
  await management(node.page).getByText('已取消', { exact: true }).waitFor()
  for (const host of [hub, node]) {
    assert.deepEqual(peers(host), [])
    assert.deepEqual(grant(host), [])
    await closeManagement(host.page)
  }
  return code
}

async function expectReadOnly(page) {
  await button(page, '管理中心').click()
  const panel = management(page)
  await button(panel, '采集计划').click()
  await panel.getByText('当前只能查看采集计划。').waitFor()
  assert(await panel.getByRole('checkbox', { name: '读取会话用量' }).isDisabled())
  assert(await panel.getByRole('checkbox', { name: '联网查询配额' }).isDisabled())
  await closeManagement(page)
}

async function delegatedWrite(hub, node, other) {
  const page = hub.page
  await switchTarget(page, node.name)
  await expectReadOnly(page)
  await openPairing(node.page)
  const editor = management(node.page)
  await selectPermission(node.page, 'collection.write')
  await button(editor, '预览委托变更').click()
  await review(node.page, { expected: ['collection.write'] })
  await button(editor, '预览委托变更').waitFor()
  assert.deepEqual(grant(node), ['collection.read', 'collection.write'])
  await page.bringToFront()
  await button(page, '管理中心').click()
  const panel = management(page)
  await button(panel, '采集计划').click()
  const interval = panel.getByLabel('采集间隔（秒）')
  await interval.fill('864')
  assert(await panel.getByRole('checkbox', { name: '联网查询配额' }).isDisabled())
  await button(panel, '预览采集计划').click()
  await review(page, { expected: ['864', node.name] })
  await panel.getByText(/已从目标节点核对采集计划/).waitFor()
  assert.deepEqual(schedule(node).saved, { usage: false, quota: false, seconds: 864 })
  assert(!schedule(hub) && !schedule(other), 'Remote schedule changed the wrong device')

  step('Revoke between preview and confirmation and verify no second write')
  await interval.fill('879')
  await button(panel, '预览采集计划').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await node.page.bringToFront()
  await button(editor, '撤回全部委托').click()
  await review(node.page)
  await editor.getByText('未授予管理权限', { exact: true }).waitFor()
  assert.deepEqual(grant(node), [])
  await page.bringToFront()
  await review(page, { expected: ['879'] })
  await panel.getByRole('alert').first().waitFor()
  assert.equal(schedule(node).saved.seconds, 864)
  assert.equal(schedule(node).revision, 1)
  await closeManagement(page)
  await closeManagement(node.page)
  await switchTarget(page, hub.name)
}

async function unpair(hub, node) {
  await openPairing(hub.page)
  const card = peerCard(hub.page, node.name)
  await button(card, '解除配对').click()
  await review(hub.page, { cancel: true, expected: [node.name] })
  assert(peers(hub).some(peer => peer.identity.name === node.name))
  await button(card, '解除配对').click()
  await review(hub.page, { expected: [node.name] })
  await card.waitFor({ state: 'hidden' })
  assert(!peers(hub).some(peer => peer.identity.name === node.name))
  await closeManagement(hub.page)
  if (peers(node).length) {
    await openPairing(node.page)
    const owner = peerCard(node.page, hub.name)
    await owner.getByText('离线', { exact: true }).waitFor()
    await button(owner, '解除配对').click()
    await review(node.page, { expected: [hub.name] })
    await owner.waitFor({ state: 'hidden' })
    await closeManagement(node.page)
  }
  assert.deepEqual(peers(node), [])
  assert.deepEqual(grant(node), [])
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  for (const [role, name] of [['hub', 'Hub'], ['node', 'East'], ['node', 'West']]) {
    machines.push(await prepareConsole(context, { role, name }))
  }
  const [hub, east, west] = machines
  const markers = machines.map(endpoint)
  step('Cancel a preview and withdraw the unused invitation')
  const cancelled = await cancellation(hub, east)
  step('Cancel pending enrollment from either side without granting access')
  const withdrawn = await cancelPending(hub, east, east)
  const declined = await cancelPending(hub, east, hub)
  step('Pair two fresh nodes, one with a read-only grant and one with no grant')
  const first = await pairConsoles(hub, east, ['collection.read'])
  const second = await pairConsoles(hub, west)
  assert.deepEqual(grant(east), ['collection.read'])
  assert.deepEqual(grant(west), [])
  assert.equal(peers(hub).length, 2)
  await matchIds(hub, east)
  await matchIds(hub, west)
  await switchTarget(hub.page, west.name)
  await button(hub.page, '管理中心').click()
  await management(hub.page).getByRole('alert').filter({ hasText: /未授予管理权限/ }).waitFor()
  await closeManagement(hub.page)
  await switchTarget(hub.page, hub.name)
  step('Grant write authority explicitly and read back a single target-only change')
  await delegatedWrite(hub, east, west)
  step('Confirm unpairing on both sides and preserve the other node')
  await unpair(hub, east)
  assert.deepEqual(peers(hub).map(item => item.identity.name), [west.name])
  assert.equal(peers(west).length, 1)
  assert(machines.every((host, i) => endpoint(host) === markers[i]), 'A host was restarted')
  for (const machine of machines) verifyHistory(machine, [cancelled, withdrawn, declined, first, second])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(machines.map(item => item.close()))
  await browser.close()
}
