// Stale approvals, permission changes, no user bus, a stopped hub, and
// reconnecting after an independent supervisor restart. Only isolated hosts.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import { action, alive, consoleHost, latest, open, processes, until, verifyPlugins } from './services-fixture.mjs'

const step = label => console.log('W14 recovery · ' + label)

async function grant(node, enabled) {
  const { page } = node
  await openPairing(page)
  await selectPermission(page, 'service.control', enabled)
  await button(management(page), '预览委托变更').click()
  await review(page)
  await closeManagement(page)
}

async function remote(hub, node) {
  await pairConsoles(hub, node, ['service.read'])
  const page = hub.page
  await switchTarget(page, node.name)
  const panel = await open(page)
  const original = await processes(page)
  await panel.getByText('目标未委托启停权限。').waitFor()
  assert.equal(await button(panel, '停止业务').count(), 0)
  assert.equal(await button(panel, '安装用户服务').count(), 0)
  await closeManagement(page)
  step('An explicit grant permits preview but its revocation invalidates approval')
  await grant(node, true)
  await open(page)
  await button(panel, '重启业务').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await grant(node, false)
  await page.bringToFront()
  await review(page)
  await panel.getByRole('alert').first().waitFor()
  assert.deepEqual(await processes(page), original)
  assert(!latest(node))
  await closeManagement(page)
  await switchTarget(page, hub.name)
}

async function local(hub) {
  const { page, host, mock } = hub
  const panel = await open(page)
  const initial = await processes(page)
  step('The loaded unit changes after preview; the old approval is refused')
  await button(panel, '安装用户服务').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  mock.fault = 'override'
  await review(page)
  await panel.getByRole('alert').first().waitFor()
  assert(!latest(hub))
  assert.deepEqual(mock.changes, [])

  step('A missing systemd user bus leaves only independent lifecycle buttons')
  mock.fault = 'offline'
  await button(panel, '重新核对').click()
  await panel.getByText('用户管理器不可用', { exact: true }).waitFor()
  assert.equal(await button(panel, '安装用户服务').count(), 0)

  step('Stop the hub locally and sign back in to the maintenance console')
  await verifyPlugins(page, hub)
  const stop = await action(page, hub, '停止业务')
  await loginAdmin(page, host)
  const recovery = await processes(page, true)
  assert.equal(recovery.manager, initial.manager)
  assert(!alive(initial.child))
  await verifyPlugins(page, hub, true)
  await panel.getByText('操作 ID · ' + stop).waitFor()
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill(stop)
  await button(panel, '查询操作').click()
  await panel.getByText('已完成', { exact: true }).waitFor()

  step('Restart the supervisor without reviving a deliberately stopped product')
  await host.restart()
  await loginAdmin(page, host)
  const stopped = await processes(page, true)
  assert(!alive(recovery.manager) && !alive(recovery.child))
  assert.notEqual(stopped.manager, recovery.manager)
  await verifyPlugins(page, hub, true)
  await panel.getByText('操作 ID · ' + stop).waitFor()
  await action(page, hub, '启动业务')
  await loginAdmin(page, host)
  const resumed = await processes(page)
  assert.equal(stopped.manager, resumed.manager)
  assert(!alive(stopped.child))
  await verifyPlugins(page, hub)
  assert.deepEqual(mock.changes, [])

  step('A killed test process leaves an explicit failure notice and a working recovery console')
  const cmd = readFileSync('/proc/' + resumed.child + '/cmdline', 'utf8').split('\0')
  assert.deepEqual(cmd.slice(1, 5), ['--home', host.state, 'serve', '--management-channel'])
  const endpoint = () => readFileSync(join(host.state, 'endpoint.json'), 'utf8')
  const marker = endpoint()
  process.kill(resumed.child, 'SIGKILL')
  await until(() => {
    try { return !alive(resumed.child) && endpoint() !== marker } catch { return false }
  }, 'Expected maintenance endpoint after a child crash')
  await loginAdmin(page, host)
  const repaired = await processes(page, true)
  assert.equal(repaired.manager, resumed.manager)
  await panel.getByRole('alert').filter({ hasText: '意外退出' }).waitFor()
  await verifyPlugins(page, hub, true)
  await action(page, hub, '启动业务')
  await loginAdmin(page, host)
  const final = await processes(page)
  assert.equal(final.manager, resumed.manager)
  await verifyPlugins(page, hub)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const hosts = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  step('A delegated reader cannot start, stop or configure the service')
  const hub = await consoleHost(context, { role: 'hub', name: 'Recovery hub', observePlugins: true })
  hosts.push(hub)
  const node = await consoleHost(context, { name: 'Recovery target' })
  hosts.push(node)
  await remote(hub, node)
  await local(hub)
  for (const machine of hosts) assert.deepEqual(machine.mock.errors, [])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(hosts.map(item => item.close()))
  await browser.close()
}
