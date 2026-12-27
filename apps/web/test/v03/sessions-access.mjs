// A separately delegated, read-only session must not authorize a migration,
// an edit, export or a later page. No captured operation or token is replayed.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole,
  review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import { cleared, inspect, openSessions, permit, read, source } from './sessions-fixture.mjs'

const step = message => console.log('[sessions-access] ' + message)

async function legacy(context, host) {
  const page = await context.newPage()
  try {
    // An ordinary link issued by this disposable installation can register
    // a legacy browser. It does not carry the WebAuthn administrator proof.
    const endpoint = JSON.parse(readFileSync(join(host.state, 'endpoint.json'), 'utf8'))
    await page.goto(host.origin + '/#token=' + endpoint.web)
    await button(page, '登录与权限').waitFor()
    assert.equal(await button(page, '管理中心').count(), 0)
    await page.goto(host.origin + '/#settings')
    await page.getByLabel('设备名称', { exact: true }).fill('Reader legacy')
    await button(page, '记住此浏览器').click()
    await button(page.getByRole('dialog'), '确认执行').click()
    await page.getByText('已记住此浏览器', { exact: true }).waitFor()
    await page.reload()
    await button(page, '登录与权限').click()
    await page.getByText(/普通浏览器连接/).waitFor()
    assert.equal(await button(page, '管理中心').count(), 0)
    await cleared(page)
  } finally {
    await page.close()
  }
}

async function grant(target, enabled) {
  await openPairing(target.page)
  await selectPermission(target.page, 'sessions.read:codex', enabled)
  await button(management(target.page), '预览委托变更').click()
  await review(target.page, { expected: ['collection.read'] })
  await closeManagement(target.page)
}

async function replacePage(page, node) {
  // A new browser window inherits the administrator session from its
  // opener, but cannot inherit the in-memory reading grant.
  const opened = page.waitForEvent('popup')
  await page.evaluate(() => { window.open('/', '_blank') })
  const second = await opened
  try {
    await button(second, '登录与权限').filter({ hasText: '管理员' }).waitFor()
    await switchTarget(second, node.name)
    await openSessions(second)
    await button(management(second), '申请限时阅读').waitFor()
    await cleared(second)
    await permit(second)
    await read(second)
    await page.bringToFront()
    await management(page).getByText(/阅读权已过期/).waitFor()
    await cleared(page)
  } finally {
    await second.close()
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  for (const [role, name] of [['hub', 'Hub'], ['node', 'Read target']]) {
    machines.push(await prepareConsole(context, { role, name }))
  }
  const [hub, node] = machines
  const { page } = hub
  const panel = management(page)
  source(node.host)
  await pairConsoles(hub, node, ['collection.read', 'sessions.read:codex'])
  await switchTarget(page, node.name)
  await openSessions(page)
  step('Read-only grant does not enable export, editing or migration')
  await permit(page, 30)
  const article = await read(page)
  assert(await button(article, '归档').isDisabled())
  assert(await button(article, '导出 JSON').isDisabled())
  assert(await button(panel, '导入文本包').isDisabled())
  step('A remembered legacy browser does not inherit a reading grant')
  await legacy(context, hub.host)
  await page.bringToFront()
  step('Wait for a real reading deadline, clear transcript and browser state')
  await panel.getByText(/阅读权已过期/).waitFor({ timeout: 36_000 })
  await cleared(page)
  await permit(page)
  await read(page)
  step('Open another page, require a separate grant and invalidate the earlier page')
  await replacePage(page, node)
  await permit(page)
  await read(page)
  await button(panel, '备份与续跑').click()
  await panel.getByText(/未委托原生会话备份/).waitFor()
  assert.equal(await button(panel, '读取停机索引').count(), 0)
  await cleared(page)
  await button(panel, '限时阅读').click()
  await button(panel, '申请限时阅读').waitFor()
  assert.equal(await panel.getByRole('searchbox').count(), 0)
  step('Revoke the grant at the target while the hub is reading')
  await permit(page)
  await read(page)
  await grant(node, false)
  await page.bringToFront()
  await article.waitFor({ state: 'hidden' })
  await cleared(page)
  await button(panel, '重新核对').click()
  await panel.getByText(/未授予限时阅读权限/).waitFor()
  await closeManagement(page)
  step('Grant again, then disconnect the target with the reader open')
  await grant(node, true)
  await openSessions(page)
  await button(panel, '重新核对').click()
  await permit(page)
  await read(page)
  await node.host.stop()
  await article.waitFor({ state: 'hidden' })
  await cleared(page)
  inspect(hub.host)
  inspect(node.host)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  try { await Promise.all(machines.map(machine => machine.close())) } finally { await browser.close() }
}
