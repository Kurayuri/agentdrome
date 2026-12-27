// The host supervisor, maintenance endpoint and business process are real.
// Only the per-user unit manager and linger observation are synthetic.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { button } from '../identity-fixture.mjs'
import { closeManagement } from '../pairing-fixture.mjs'
import { action, alive, open, processes, reconnect, until, verifyPlugins } from '../services-fixture.mjs'
import { state } from './evidence.mjs'

export const grants = ['service.read', 'service.control', 'service.install']
export const installation = { target: { observePlugins: true } }

export async function prepare({ standalone, evidence }) {
  const panel = await open(standalone.page)
  await panel.getByText('无独立管理组件', { exact: true }).waitFor()
  assert.equal(await button(panel, '停止业务').count(), 0)
  assert.equal(await button(panel, '安装用户服务').count(), 0)
  await closeManagement(standalone.page)
  evidence('F01', '单机对照缺少独立管理组件', '引导时已显示缺失，未提供启停与安装控件', standalone)
}

async function restart({ page, hub, target, evidence }) {
  const running = await processes(page)
  await verifyPlugins(page, target)
  const stopped = await action(page, target, '停止业务')
  assert(!alive(running.child) && alive(running.manager))
  let panel = await reconnect(hub, target)
  const maintenance = await processes(page, true)
  assert.equal(maintenance.manager, running.manager)
  await verifyPlugins(page, target, true)
  await panel.getByText('操作 ID · ' + stopped).waitFor()
  assert.equal(await button(panel, '采集计划').count(), 0)
  assert.equal(await button(panel, '插件与套件').count(), 0)
  evidence('F01', '业务离线时仅剩独立管理与维护端点', '业务 PID 已退出，独立管理 PID 未变，维护端点可查停机回执')
  await action(page, target, '启动业务')
  assert(!alive(maintenance.child))
  await reconnect(hub, target)
  const started = await processes(page)
  assert.equal(started.manager, running.manager)
  await verifyPlugins(page, target)
  await action(page, target, '重启业务')
  assert(!alive(started.child))
  panel = await reconnect(hub, target)
  const restarted = await processes(page)
  assert.equal(started.manager, restarted.manager)
  assert.notEqual(started.child, restarted.child)
  await panel.getByText('重启业务 · 已核对').waitFor()
  evidence('F03', '停止、启动和重启均产生可校验的进程变化', '中心可控制已停业务重新上线，重启后子进程更新，管理 PID 保持不变')
  return { panel, restarted }
}

export async function run(ctx) {
  const { page, hub, target, other, evidence } = ctx
  const before = state(target, 'identity').id
  const { panel, restarted } = await restart(ctx)
  const offset = target.mock.changes.length
  await action(page, target, '安装用户服务')
  assert(existsSync(target.mock.file))
  await action(page, target, '启用自启')
  await panel.getByText('已启用自启', { exact: true }).waitFor()
  await panel.getByText(/用户级 linger 已关闭/).waitFor()
  await action(page, target, '转到后台')
  await until(() => !alive(restarted.manager), 'Foreground manager did not exit')
  assert(!alive(restarted.child))
  const backgroundPanel = await reconnect(hub, target)
  const background = await processes(page)
  assert.equal(background.manager, target.mock.background())
  await backgroundPanel.getByText('后台管理', { exact: true }).waitFor()
  await action(page, target, '关闭自启')
  await action(page, target, '卸载用户服务')
  await backgroundPanel.getByText('尚未安装', { exact: true }).waitFor()
  assert(!existsSync(target.mock.file))
  assert(alive(background.manager) && alive(background.child))
  assert.equal(state(target, 'identity').id, before)
  assert.equal(state(target, 'paired')[0].identity.id, state(hub, 'identity').id)
  assert.deepEqual(target.mock.changes.slice(offset), ['daemon-reload', 'enable', 'start', 'disable', 'daemon-reload'])
  assert.deepEqual(hub.mock.changes, [])
  assert.deepEqual(other.mock.changes, [])
  evidence('F02', '目标专用单元完成前后台交接与卸载', '模拟用户管理器核验了启动参数，旧管理进程已退出，卸载后节点身份和配对保留')
  evidence('F04', '只更改目标专用单元的自启', '启用与关闭各一次，用户级 linger 显示关闭，中心与乙未修改单元')
  await closeManagement(page)
}
