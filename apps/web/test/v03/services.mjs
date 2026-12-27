// W14. Two real isolated Linux supervisors and an unmanaged ordinary service.
// Browser-only administration. Cross-check the parent journal, process tree,
// target audit and a synthetic plugin's invocation count independently.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, peerCard, switchTarget,
} from './pairing-fixture.mjs'
import { action, alive, consoleHost, latest, open, processes, reconnect, until } from './services-fixture.mjs'

const step = label => console.log('W14 · ' + label)
async function control(hub, node) {
  step('Delegate explicit service access to the hub over the browser-approved peer link')
  await pairConsoles(hub, node, ['service.read', 'service.control', 'service.install'])
  await switchTarget(hub.page, node.name)
  const page = hub.page
  let running = await processes(page)
  const initial = node.launches()
  step('Withdraw an approval, stop the business process and keep the parent alive')
  await action(page, node, '停止业务', { cancel: true })
  assert(!latest(node))
  assert(alive(running.child))
  const stop = await action(page, node, '停止业务')
  assert(!alive(running.child))
  assert(alive(running.manager))
  let dialog = await reconnect(hub, node)
  const recovery = await processes(page, true)
  assert.equal(recovery.manager, running.manager)
  assert.equal(node.launches(), initial, 'Stopping must not run a plugin in the maintenance console')
  await dialog.getByText('操作 ID · ' + stop).waitFor()
  assert.equal(await button(dialog, '采集计划').count(), 0)
  assert.equal(await button(dialog, '插件与套件').count(), 0)

  step('Use the hub while the target product is fully stopped, then start it again')
  await action(page, node, '启动业务')
  assert(!alive(recovery.child))
  await reconnect(hub, node)
  running = await processes(page)
  assert.equal(running.manager, recovery.manager)
  assert(node.launches() > initial)

  step('Restart and distinguish the new business PID from both existing processes')
  await action(page, node, '重启业务')
  assert(!alive(running.child))
  dialog = await reconnect(hub, node)
  const restarted = await processes(page)
  assert.equal(running.manager, restarted.manager)
  assert.notEqual(running.child, restarted.child)
  await dialog.getByText('重启业务 · 已核对').waitFor()

  step('Reject an unexpected drop-in and roll back an unsuccessful unit reload')
  node.mock.fault = 'override'
  await button(dialog, '重新核对').click()
  await dialog.getByText('单元与当前安装不符', { exact: true }).waitFor()
  assert.equal(await button(dialog, '安装用户服务').count(), 0)
  assert.deepEqual(node.mock.changes, [])
  node.mock.fault = 'reload'
  await button(dialog, '重新核对').click()
  await action(page, node, '安装用户服务', { fail: true })
  assert(!existsSync(node.mock.file))
  node.mock.fault = null
  step('Install and enable just the dedicated user service, then hand off to the manager')
  await action(page, node, '安装用户服务')
  assert(existsSync(node.mock.file))
  await action(page, node, '启用自启')
  await dialog.getByText('已启用自启', { exact: true }).waitFor()
  await action(page, node, '转到后台')
  await until(() => !alive(restarted.manager), 'Foreground supervisor did not exit')
  assert(!alive(restarted.child))
  dialog = await reconnect(hub, node)
  const background = await processes(page)
  assert.equal(background.manager, node.mock.background())
  await dialog.getByText('后台管理', { exact: true }).waitFor()
  await action(page, node, '关闭自启')
  await action(page, node, '卸载用户服务')
  await dialog.getByText('尚未安装', { exact: true }).waitFor()
  assert(!existsSync(node.mock.file))
  assert(alive(background.manager) && alive(background.child))
  assert.deepEqual(node.mock.changes, ['daemon-reload', 'enable', 'start', 'disable', 'daemon-reload'])
  assert.deepEqual(hub.mock.changes, [])
  assert(!latest(hub))
  await closeManagement(page)

  step('Read the preserved account and paired hub after uninstalling the unit')
  await node.page.bringToFront()
  await loginAdmin(node.page, node.host)
  await openPairing(node.page)
  await peerCard(node.page, hub.name).getByText('在线', { exact: true }).waitFor()
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const hosts = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  step('Confirm that a normal unsupervised installation exposes no service control')
  const ordinary = await consoleHost(context, { role: 'standalone', name: 'Ordinary', supervised: false })
  hosts.push(ordinary)
  const dialog = await open(ordinary.page)
  await dialog.getByText('无独立管理组件', { exact: true }).waitFor()
  assert.equal(await button(dialog, '停止业务').count(), 0)
  assert.equal(await button(dialog, '安装用户服务').count(), 0)
  step('Deploy independent management for the hub and the target')
  const hub = await consoleHost(context, { role: 'hub', name: 'Service hub' })
  hosts.push(hub)
  const node = await consoleHost(context, { name: 'Service target' })
  hosts.push(node)
  await control(hub, node)
  for (const machine of hosts) assert.deepEqual(machine.mock.errors, [])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(hosts.map(item => item.close()))
  await browser.close()
}
