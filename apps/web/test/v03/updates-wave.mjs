// Operate only the central browser. Read the target's durable receipts and
// restored copy independently; never inject invitations or approval tickets.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync, readlinkSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button, loginAdmin } from './identity-fixture.mjs'
import { management, openPairing, review, selectPermission } from './pairing-fixture.mjs'
import {
  approve, journal, openReport, peerStatus, restored, untilUpdate, waitReceipt,
} from './updates-fixture.mjs'

// Check only the fixture manager's own children. A correct journal alone
// would not establish which signed directory the live business process uses.
function runningRelease(machine, build) {
  const state = journal(machine)
  assert.equal(state.active.sha256, build.sha256)
  assert.equal(state.active.version, build.version)
  const manager = machine.host.pid
  assert(Number.isInteger(manager) && manager > 0)
  const parent = '/proc/' + manager
  const release = join(dirname(dirname(machine.binary)), build.id, 'agentdrome')
  const children = new Set()
  for (const task of readdirSync(parent + '/task')) {
    try {
      const ids = readFileSync(parent + '/task/' + task + '/children', 'utf8')
      for (const pid of ids.match(/\d+/g) ?? []) children.add(pid)
    } catch (error) {
      if (error.code !== 'ENOENT') throw error // A short-lived helper thread exited.
    }
  }
  const processes = []
  for (const pid of children) {
    try {
      const exe = readlinkSync('/proc/' + pid + '/exe')
      if (exe.endsWith('/agentdrome')) processes.push(exe)
    } catch (error) {
      if (error.code !== 'ENOENT') throw error
    }
  }
  assert.deepEqual(processes, [release], 'Expected one live business process from ' + build.id)
}

function restoredPermissions(target, receipt) {
  const root = join(target.host.home, '.local/share/agentdrome-backups')
  const path = join(root, readdirSync(root)[0], 'restore-' + receipt.id, 'host.sqlite3')
  assert(existsSync(path))
  const db = new DatabaseSync(path, { readOnly: true })
  try {
    const revoked = db.prepare("SELECT count(*) AS n FROM kv WHERE k IN ('console.identity.v1','console.devices.v1','management.delegation.v1')").get()
    assert.equal(revoked.n, 0)
  } finally { db.close() }
}

async function archiveRoundtrip(ctx) {
  const { target, page, go } = ctx
  await go(target)
  const panel = await openReport(page)
  const saved = await approve(page, target, '创建加密备份')
  const area = panel.getByRole('region', { name: '创建加密备份 · ' + saved.id })
  const archived = async () => {
    await area.waitFor({ timeout: 45_000 })
    assert((await area.innerText()).includes(saved.backup.sha256))
  }
  await archived()
  const checked = await approve(page, target, '核验备份', { expected: [saved.id], container: area })
  await panel.getByText('操作 ID · ' + checked.id, { exact: true }).waitFor({ timeout: 45_000 })
  await archived()
  const isolated = await approve(page, target, '隔离恢复', { expected: [saved.id], container: area })
  await panel.getByText('操作 ID · ' + isolated.id, { exact: true }).waitFor({ timeout: 45_000 })
  restoredPermissions(target, isolated)
  return isolated
}

function operations(machine) {
  const db = new DatabaseSync(join(machine.host.state, 'host.sqlite3'), { readOnly: true })
  try {
    return JSON.parse(db.prepare("SELECT v FROM kv WHERE k='management.operations.v1'").get().v)
      .map(({ record }) => record)
  } finally { db.close() }
}

async function offlineGate(ctx) {
  const { page, target, other } = ctx
  const expansion = button(peerStatus(page, other), '扩批到此节点')
  await expansion.click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await target.host.stop()
  await review(page, { expected: ['扩批一台', other.name] })
  await management(page).getByText(/操作未完成|已变化/).first().waitFor()
  await peerStatus(page, target).getByText('离线，未核验').waitFor()
  assert(await expansion.isDisabled())
  assert.equal(journal(other), null)
  await target.host.start()
}

async function grantGate(ctx) {
  const { page, target, other } = ctx
  const expansion = button(peerStatus(page, other), '扩批到此节点')
  await expansion.click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await target.page.bringToFront()
  await loginAdmin(target.page, target.host)
  await openPairing(target.page)
  async function edit(value) {
    await target.page.bringToFront()
    await selectPermission(target.page, 'updates.install', value)
    await button(management(target.page), '预览委托变更').click()
    await review(target.page)
    await page.bringToFront()
  }
  await edit(false)
  await review(page, { expected: [other.name] })
  await management(page).getByText(/操作未完成|已变化/).first().waitFor()
  await peerStatus(page, target).getByText(/未委托版本安装/).waitFor()
  assert(await expansion.isDisabled())
  assert.equal(journal(other), null)
  await edit(true)
}

export async function runWave(ctx, { disconnect = false, changeGrant = disconnect } = {}) {
  const { page, hub, target, other, go, evidence } = ctx
  const catalog = JSON.parse(readFileSync(join(dirname(dirname(hub.binary)), 'catalog-v1.json')))
  const [base, next] = catalog.releases
  await go(hub)
  const panel = await openReport(page)
  const first = peerStatus(page, target)
  const second = peerStatus(page, other)
  await first.waitFor()
  assert(await button(first, '设为首台试点').isDisabled())
  const center = await approve(page, hub, '切换到 ' + next.version, { expected: [next.sha256, '隔离副本'] })
  await restored(hub, center)
  await panel.getByText('批次 ID · ' + center.id, { exact: true }).waitFor()
  runningRelease(hub, next)
  evidence('F05', '中心升级后重新登录并回读原批次、版本、摘要和执行 ID',
    '中心 ' + base.version + ' → ' + next.version + '，批次与切换回执一致，清单摘要已核对', hub)
  if (disconnect) {
    await button(first, '设为首台试点').click()
    await review(page, { cancel: true, expected: ['首台试点', target.name] })
    const cancellation = operations(target).findLast(row => row.action === 'updates.target')
    assert.equal(cancellation.state, 'cancelled')
    assert.equal(journal(target), null)
    await button(first, '设为首台试点').click()
    await review(page, { expected: ['首台试点', target.name] })
    const interrupted = await untilUpdate(() => {
      const row = journal(target)?.history[0]
      return row?.phase === 'probe' && row
    }, 'Pilot did not reach isolated health assessment')
    await target.host.stop('SIGKILL')
    await target.host.start()
    const rejected = await waitReceipt(target, null, 'recovered')
    assert.equal(interrupted.id, rejected.id)
    const archive = join(target.host.home, '.local/share/agentdrome-backups')
    const account = join(archive, readdirSync(archive)[0])
    assert(!readdirSync(account).some(name => name.startsWith('probe-')))
    await first.getByText(/试点 · 操作失败/).waitFor({ timeout: 45_000 })
    runningRelease(target, base)
    assert(await button(second, '扩批到此节点').isDisabled())
    assert.equal(journal(other), null)
    evidence('F06', '试点在隔离健康检查阶段中断', '试点自动回退，中心阻止扩批，第二台无安装记录', target)
  }
  const stage = async (machine, label, expected = []) => {
    const row = peerStatus(page, machine)
    const receipt = await approve(page, machine, label, { container: row, expected: [machine.name, ...expected] })
    await row.getByText('目标操作 ID · ' + receipt.id, { exact: true }).waitFor({ timeout: 45_000 })
    assert(receipt.backup && receipt.backup.bytes > 0)
    return receipt
  }
  const pilot = await stage(target, '设为首台试点', [next.sha256, '首台试点'])
  await first.getByText(/试点 · 已回读，健康检查通过/).waitFor({ timeout: 45_000 })
  assert.equal(journal(target).installation, pilot.id)
  runningRelease(target, next)
  assert.equal(journal(other), null)
  if (changeGrant) {
    await grantGate(ctx)
    await first.getByText(/试点 · 已回读，健康检查通过/).waitFor({ timeout: 45_000 })
  }
  if (disconnect) {
    await offlineGate(ctx)
    await first.getByText(/试点 · 已回读，健康检查通过/).waitFor({ timeout: 45_000 })
  }
  const expansion = await stage(other, '扩批到此节点', [next.sha256, '扩批一台'])
  await second.getByText(/扩批 · 已回读，健康检查通过/).waitFor({ timeout: 45_000 })
  assert.equal(journal(other).installation, expansion.id)
  for (const machine of [hub, target, other]) runningRelease(machine, next)
  evidence('F06', '一台试点回报实际健康后才放行扩批', '三台的生效版本、清单摘要和业务进程路径一致，试点和扩批均有独立备份与目标回执', other)
  const isolated = await archiveRoundtrip(ctx)
  evidence('F07', '目标独立冷备份、核验和隔离恢复', '浏览器回读三次操作，独立副本未保留管理员设备和中心委托', target)
  await go(hub)
  await openReport(page)
  await stage(other, '回退此节点', [base.sha256])
  await second.getByText(/回退 · 健康检查通过/).waitFor({ timeout: 45_000 })
  await panel.getByText(/本批已回退，停止扩批/).waitFor()
  await stage(target, '回退此节点', [base.sha256])
  await first.getByText(/回退 · 健康检查通过/).waitFor({ timeout: 45_000 })
  assert(operations(target).some(row => row.id === isolated.id && row.state === 'succeeded'))
  evidence('F06', '回退时使用最新状态', '回退后仍能独立核对试点切版后新增的恢复操作', target)
  const rollback = await approve(page, hub, '回退到 ' + base.version, { expected: [base.sha256] })
  await restored(hub, rollback)
  for (const machine of [hub, target, other]) runningRelease(machine, base)
  await untilUpdate(async () => (await first.innerText()).includes('运行正常') && (await second.innerText()).includes('运行正常'), 'Nodes did not reconnect after center rollback')
}
