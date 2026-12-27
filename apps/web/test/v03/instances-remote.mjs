// W07 across an actual delegated mTLS peer. No shared admin accounts, direct
// management calls, modified browser storage or prepared permission state.
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import { bindLogin, installLogins } from './login-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles,
  prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import {
  instance, instanceClient, createInstance, connectInstance, observations,
  openInstances, sendText, startInstance,
} from './instances-fixture.mjs'

const step = text => console.log('[instances remote] ' + text)
const scopes = ['login.read', 'login.manage', 'instances.read', 'instances.manage',
  'instances.control', 'instances.output', 'instances.interact']
const label = '远端工作区'
const text = '!echo synthetic-text-only'
const reply = '模拟回复：' + text
const turns = host => observations(host).filter(row => row.event === 'turn/start').length
const draft = page => page.getByRole('dialog', { name: '核对管理操作', exact: true })

async function legacy(browser, host) {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  try {
    const page = await context.newPage()
    const deployment = JSON.parse(readFileSync(join(host.state, 'endpoint.json'), 'utf8'))
    await page.goto(host.origin + '/#token=' + deployment.web)
    await button(page, '登录与权限').click()
    await page.getByText(/普通浏览器连接/).waitFor()
    assert.equal(await button(page, '管理中心').count(), 0)
    assert(!(await page.locator('body').innerText()).includes(text))
  } finally { await context.close() }
}

async function outdatedLogin(page, node) {
  // The browser copies sessionStorage on ordinary window.open. Logging out
  // from that window invalidates the first tab's pending approval too.
  const windowOpened = page.waitForEvent('popup')
  await page.evaluate(() => { window.open('/', '_blank') })
  const second = await windowOpened
  await button(second, '登录与权限').filter({ hasText: '管理员' }).waitFor()
  await page.bringToFront()
  const card = instance(page, label)
  await card.getByRole('textbox', { name: '发送给客户端的文字' }).fill('expired-draft')
  await button(card, '预演发送').click()
  await draft(page).waitFor()
  await second.bringToFront()
  await button(second, '登录与权限').click()
  await button(second.getByRole('dialog', { name: '登录与权限' }), '退出登录').click()
  await button(second, '使用通行密钥登录').waitFor()
  await second.close()
  await page.bringToFront()
  const confirm = button(draft(page), '确认执行')
  if (await confirm.isVisible()) {
    // Focus refresh may already have closed the dialog.
    await confirm.click({ timeout: 1500 }).catch(() => {})
  }
  await button(page, '使用通行密钥登录').waitFor()
  assert.equal(turns(node.host), 1)
  assert(!(await page.locator('body').innerText()).includes(text))
  await loginAdmin(page)
  await switchTarget(page, node.name)
  await openInstances(page)
  await connectInstance(page, label)
  await card.getByText(reply, { exact: true }).waitFor()
}

async function reduceGrant(node, hub) {
  await openPairing(node.page)
  for (const permission of scopes) {
    if (permission !== 'instances.read') await selectPermission(node.page, permission, false)
  }
  await button(management(node.page), '预览委托变更').click()
  await review(node.page, { expected: ['instances.read'] })
  await management(node.page).getByText(/已完成/).first().waitFor()
  await hub.page.bringToFront()
  await review(hub.page, { privateText: 'revoked-draft' })
  await management(hub.page).getByRole('alert').first().waitFor()
  await closeManagement(hub.page)
  await openInstances(hub.page)
  const card = instance(hub.page, label)
  await card.getByText('目标未委托输出读取权限。', { exact: true }).waitFor()
  await card.getByText(/退出码 0/).waitFor()
  assert(await button(card, '启动').isDisabled())
  assert(await button(card, '删除').isDisabled())
  assert.equal(await card.getByRole('textbox').count(), 0)
  assert.equal(await card.getByRole('log').count(), 0)
  assert(!(await card.innerText()).includes(text))
  assert.equal(turns(node.host), 1, 'Revoked preview sent a turn')
  const pid = observations(node.host).find(record => record.event === 'spawn').pid
  assert(!existsSync('/proc/' + pid), 'Worker survived delegation revocation')
}

async function grantOutputAgain(node, hub) {
  await node.page.bringToFront()
  await selectPermission(node.page, 'instances.output')
  await button(management(node.page), '预览委托变更').click()
  await review(node.page, { expected: ['instances.output'] })
  await management(node.page).getByText(/已完成/).first().waitFor()
  await hub.page.bringToFront()
  await closeManagement(hub.page)
  await openInstances(hub.page)
  const card = instance(hub.page, label)
  await button(card, '查看输出').click()
  await card.getByRole('alert').waitFor()
  assert.equal(await card.getByRole('log').count(), 0)
  assert(!(await card.innerText()).includes(text))
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  const hub = await prepareConsole(context, { role: 'hub', name: 'Instance hub' })
  machines.push(hub)
  const node = await prepareConsole(context, { name: 'Instance target' })
  machines.push(node)
  const page = hub.page
  installLogins(node.host, { codexFallback: instanceClient })
  step('Pair, delegate, bind and launch on the selected node only')
  await pairConsoles(hub, node, scopes)
  await switchTarget(page, node.name)
  await bindLogin(page, node.host, '节点登录')
  await createInstance(page, label)
  await startInstance(page, label)
  await connectInstance(page, label)
  await sendText(page, label, text)
  const card = instance(page, label)
  await card.getByText(reply, { exact: true }).waitFor()
  assert.equal(turns(node.host), 1)
  assert.equal(observations(hub.host).length, 0)
  step('A distinct node operator and an old read-only link cannot see the session')
  await openInstances(node.page)
  await management(node.page).getByText('尚无受管实例').waitFor()
  assert.equal(await instance(node.page, label).count(), 0)
  await closeManagement(node.page)
  await legacy(browser, hub.host)
  step('Invalidate a pending turn from a second tab and reattach with a fresh login')
  await outdatedLogin(page, node)
  step('Reduce to monitoring only between preview and confirmation')
  await card.getByRole('textbox', { name: '发送给客户端的文字' }).fill('revoked-draft')
  await button(card, '预演发送').click()
  await draft(page).waitFor()
  await reduceGrant(node, hub)
  step('Granting output again does not restore access to a previous generation')
  await grantOutputAgain(node, hub)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(machines.map(machine => machine.close()))
  await browser.close()
}
