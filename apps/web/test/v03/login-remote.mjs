// W05 + W06 on three independent loopback installations. Provision and
// delegate exclusively through the visible WebAuthn administrator consoles.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole,
  review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import {
  account, bindLogin, calls, chooseLogin, createLogin, installLogins, mode, openLogin, startDevice,
} from './login-fixture.mjs'

const step = text => console.log('[login-remote] ' + text)

async function delegate(node, enabled) {
  await openPairing(node.page)
  await selectPermission(node.page, 'login.manage:codex', enabled)
  await button(management(node.page), '预览委托变更').click()
  await review(node.page, { expected: ['login.read'] })
  await closeManagement(node.page)
}

async function revoked(host) {
  const end = Date.now() + 10_000
  while (!calls(host).includes('account/login/cancel') && Date.now() < end) await delay(100)
  assert(calls(host).includes('account/login/cancel'), 'Revoking a grant must close the device attempt')
}

function noCredentials({ host }) {
  const database = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    for (const sql of ['SELECT entry FROM audit', 'SELECT v FROM kv']) {
      const persisted = JSON.stringify(database.prepare(sql).all())
      for (const marker of ['private-fixture', 'TEST-1234', 'auth.openai.com/codex/device']) {
        assert(!persisted.includes(marker), 'A host persisted native login material')
      }
    }
    assert(!existsSync(join(host.home, '.codex', 'auth.json')))
  } finally {
    database.close()
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  for (const [role, name] of [['hub', 'Control'], ['node', 'Target'], ['node', 'Read-only']]) {
    const machine = await prepareConsole(context, { role, name })
    machines.push(machine)
    installLogins(machine.host)
  }
  const [hub, target, other] = machines
  const { page } = hub
  const panel = management(page)
  step('One browser enrolls two nodes with different permissions')
  await pairConsoles(hub, target, ['login.read:codex', 'login.manage:codex'])
  await pairConsoles(hub, other, ['login.read:codex'])
  await switchTarget(page, other.name)
  await openLogin(page)
  await panel.getByText('此目标尚无受管账号').waitFor()
  assert.equal(await button(panel, '登记账号').count(), 0)
  await button(panel, 'Antigravity').click()
  await panel.getByText('此节点未授予查看受管登录账号的权限。').waitFor()
  assert.equal(await button(panel, '登记账号').count(), 0)
  await switchTarget(page, target.name)
  step('Only the explicitly selected node runs an official device flow')
  await bindLogin(page, target.host, 'Remote')
  await openLogin(page)
  await createLogin(page, 'Pending')
  mode(target.host, 'hold')
  await startDevice(page, 'Pending')
  step('An independent target administrator cannot resume a hub session')
  await openLogin(target.page)
  await account(target.page, 'Remote').waitFor()
  assert.equal(await account(target.page, 'Remote').getByText(/当前选择/).count(), 0)
  assert.equal(await management(target.page).getByText('TEST-1234').count(), 0)
  assert.equal(await button(management(target.page), '取消本次登录').count(), 0)
  step('Revoke during authorization, cancel the client and remove the code')
  await delegate(target, false)
  await revoked(target.host)
  await page.bringToFront()
  await button(panel, '重新核对').click()
  await panel.getByText('TEST-1234').waitFor({ state: 'hidden' })
  await button(panel, '登记账号').waitFor({ state: 'hidden' })
  await account(page, 'Remote').waitFor()
  assert.equal(await account(page, 'Remote').getByText(/当前选择/).count(), 0)
  await closeManagement(page)
  step('Re-granting does not resurrect the old selection or device challenge')
  await delegate(target, true)
  await openLogin(page)
  await button(panel, '登记账号').waitFor()
  assert.equal(await panel.getByText('TEST-1234').count(), 0)
  const item = account(page, 'Remote')
  assert.equal(await button(item, '切换至此账号').count(), 0)
  mode(target.host, 'complete')
  await button(item, '回读身份').click()
  await review(page, { expected: ['Remote'] })
  await chooseLogin(page, 'Remote')
  assert.deepEqual(calls(hub.host), [])
  assert.deepEqual(calls(other.host), [])
  assert.equal(calls(target.host).filter(method => method === 'account/login/start').length, 2)
  for (const machine of machines) noCredentials(machine)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  try { await Promise.all(machines.map(machine => machine.close())) } finally { await browser.close() }
}
