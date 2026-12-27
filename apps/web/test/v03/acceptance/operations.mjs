// Confirmations are observed in the browser and reconciled with target-side
// receipts. A lost response and a stopped process are independent failures.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { calls, loseReply, operation, state } from '../operations-fixture.mjs'
import { closeManagement, management, openPairing, peerCard, review } from '../pairing-fixture.mjs'
import { registry } from '../plugins-fixture.mjs'
import { measureWithFixture } from '../refresh-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { samples, usageFile } from './refresh.mjs'

export const grants = ['collection.read', 'collection.write', 'collection.quota']
const done = ['preview', 'started', 'ok']
const modal = page => page.getByRole('dialog', { name: '核对管理操作', exact: true })
const interval = page => management(page).getByLabel('采集间隔（秒）', { exact: true })
const job = (page, name) => management(page).getByRole('row').filter({ hasText: name })

async function open(page) {
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '采集计划').click()
}

async function preview(ctx, name = '预览采集计划') {
  const { page, host, target } = ctx
  await button(management(page), name).click()
  const box = modal(page)
  await box.getByText(target.name, { exact: true }).waitFor()
  const id = (await box.getByText(/^操作 ID /).innerText()).split(' ').at(-1)
  operation(host, id, 'preview', ['preview'])
  return id
}

async function lookup(page, id, label) {
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill(id)
  await button(panel, '查询操作').click()
  await panel.getByText('操作 ID · ' + id, { exact: true }).waitFor()
  await panel.getByText(label, { exact: true }).waitFor()
}

async function confirmed(ctx, revision) {
  const { page, host } = ctx
  await management(page).getByText('已从目标节点核对采集计划 · 修订 ' + revision, { exact: true }).waitFor()
  assert.equal(state(host).schedule.revision, revision)
}

async function usage(ctx, confirms) {
  const { page, host, evidence } = ctx
  const panel = management(page)
  const rows = () => samples(host, 'usage', 'codex').filter(item => item.metric.usage.model === 'w16-auto')
  usageFile(host, 'w16-schedule', new Date().toISOString(), 23, 'w16-auto')
  await open(page)
  await panel.getByText('当前生效 · 仅手动同步').waitFor()
  await button(panel, '刷新计划').click()
  await panel.getByLabel('读取会话用量').check()
  await interval(page).fill('1800')
  const cancel = await preview(ctx)
  // An outstanding preview owns the modal. Changing either the target or
  // inputs requires leaving that review and obtaining a new operation ID.
  assert.equal(await page.getByRole('button', { name: /^切换节点，当前 / }).count(), 0)
  assert.equal(await modal(page).getByRole('spinbutton').count(), 0)
  await review(page, { cancel: true, expected: ['1800'] })
  operation(host, cancel, 'cancelled', ['preview', 'cancelled'])
  assert(!state(host).schedule)
  assert.deepEqual(rows(), [])
  await panel.getByLabel('读取会话用量').check()
  await interval(page).fill('3600')
  const id = await preview(ctx)
  assert.notEqual(id, cancel)
  const reviewText = await modal(page).innerText()
  assert(reviewText.includes('3600') && !reviewText.includes('1800 秒'))
  await button(modal(page), '确认执行').dblclick()
  await confirmed(ctx, 1)
  operation(host, id, 'succeeded', done)
  assert.deepEqual(confirms, [id])
  operation(host, cancel, 'cancelled', ['preview', 'cancelled'])
  assert.equal(state(host).schedule.saved.seconds, 3600)
  evidence('A06', '修改采集参数必须重新预演', '取消 1800 秒的预演后，3600 秒获得新的操作 ID。确认只带新 ID 和凭据，目标仅保存新计划')
  const row = job(page, 'Codex · 用量')
  await row.getByText('成功', { exact: true }).waitFor()
  for (const index of [3, 4]) assert.notEqual(await row.getByRole('cell').nth(index).innerText(), '—')
  assert.deepEqual(rows().map(item => item.metric.usage.input), [23])
  await button(panel, '查看执行历史').click()
  await panel.getByText('结束时间', { exact: true }).waitFor()
  await row.getByText('成功', { exact: true }).waitFor()
  await button(panel, '查看最近状态').click()
  evidence('E01', '仅浏览不采集，确认后显示实际执行记录与下次调度', '甲识别本次唯一一条定时样本，状态时间和历史记录齐全')
}

async function pause(ctx, confirms) {
  const { page, hub, host, evidence } = ctx
  const panel = management(page)
  const saved = await preview(ctx, '暂停采集')
  await loseReply(page, hub.host, 'confirm', async () => {
    await button(modal(page), '确认执行').click()
    await panel.getByText(/结果未知/).first().waitFor()
  })
  operation(host, saved, 'succeeded', done)
  await page.reload()
  await ctx.go()
  await lookup(page, saved, '已完成')
  await button(panel, '核对当前采集计划').click()
  await panel.getByText('当前生效 · 已暂停').waitFor()
  assert(state(host).schedule.paused)
  assert.equal(confirms.filter(id => id === saved).length, 1)
  await open(page)
  await preview(ctx, '恢复采集')
  await review(page)
  await confirmed(ctx, 3)
  assert(!state(host).schedule.paused)
  evidence('A07', '取消、双击和丢回执后均按目标操作 ID 回查', '双击只送达一次，丢回执显示结果未知，刷新后读到暂停成功且未重发')
  return saved
}

async function quota(ctx, baseline) {
  const { page, host, evidence } = ctx
  const panel = management(page)
  const records = () => samples(host, 'quota', 'agy').length
  const before = records()
  await panel.getByLabel('联网查询配额').check()
  const id = await preview(ctx)
  assert.equal(operation(host, id, 'preview').action, 'collection.quota')
  assert.equal(calls(host), baseline)
  // The hub can still have a fresh verification from a preceding privileged
  // operation. review() checks the disabled state whenever a new proof is due.
  await review(page, { expected: ['collection.quota'] })
  await confirmed(ctx, 4)
  await job(page, 'Antigravity · 配额').getByText('成功', { exact: true }).waitFor()
  const unavailable = job(page, 'Codex · 配额')
  await unavailable.getByText(/配额不可用/).waitFor()
  await unavailable.getByText(/退避至/).waitFor()
  await until(() => records() === before + 1, 'Missing scheduled quota observation')
  evidence('E01', '单个来源失败不阻断其他来源，展示退避时间', 'Codex 配额不可用并退避，Antigravity 成功入账')
  await preview(ctx, '暂停采集')
  await review(page)
  await confirmed(ctx, 5)
  assert.deepEqual(state(host).schedule, {
    revision: 5, paused: true, saved: { usage: true, quota: true, seconds: 3600 },
  })
  assert.equal(calls(host), baseline + 1)
  evidence('E02', '用量与联网分别核准，暂停和恢复逐一回读', '目标最终为修订 5 并暂停，合成配额只请求一次并新增一条记录')
}

async function offline(ctx, saved, confirms) {
  const { page, host, target, other, hub, evidence } = ctx
  const count = confirms.length
  const interrupted = await preview(ctx, '恢复采集')
  // A refresh closes the only window with a confirmation ticket. A user can
  // still look up this public operation ID on either node from the same tab.
  await page.reload()
  await ctx.go(other)
  await button(page, '管理中心').click()
  const panel = management(page)
  await button(panel, '操作记录').click()
  await panel.getByLabel('操作 ID', { exact: true }).fill(interrupted)
  await button(panel, '查询操作').click()
  await panel.getByText(/此节点没有可查看的对应操作/).waitFor()
  assert.equal(await button(page, '确认执行').count(), 0)
  await ctx.go()
  await lookup(page, interrupted, '等待确认')
  await panel.getByText(/只能从原预演窗口确认/).waitFor()
  assert.equal(await button(page, '确认执行').count(), 0)
  operation(host, interrupted, 'preview', ['preview'])
  assert.equal(confirms.length, count)
  evidence('A06', '待确认操作不能通过切换目标继续提交', '甲的待确认 ID 在乙查询无记录。返回甲可见原预演且仅能取消，无法从历史窗口继续确认', other)
  await host.stop()
  await page.reload()
  await openPairing(page)
  const card = peerCard(page, target.name)
  await card.getByText('离线', { exact: true }).waitFor()
  await card.getByText(/最后在线/).waitFor()
  await peerCard(page, other.name).getByText('在线', { exact: true }).waitFor()
  await host.start()
  await card.getByText('在线', { exact: true }).waitFor()
  await closeManagement(page)
  await ctx.go()
  await lookup(page, interrupted, '预演过期')
  operation(host, interrupted, 'expired')
  await lookup(page, saved, '已完成')
  assert.equal(confirms.length, count)
  assert.equal(state(host).schedule.revision, 5)
  assert(!state(hub.host).schedule && !state(other.host).schedule)
  await closeManagement(page)
  if (ctx.catalogItem) {
    const id = ctx.catalogItem.manifest.id
    const after = registry(host)
    assert(!after.installed[id] && !after.bindings.some(row => row.plugin === id))
    assert(after.suites.installed.agy)
    assert(existsSync(join(host.state, 'data', id, 'retained')))
    evidence('C04', '重新加载后不复活已卸载程序', '已卸载的目录插件和绑定均未恢复，私有文件与共享套件仍在')
  }
  evidence('A04', '离线显示最后观测，重连恢复在线', '甲重启期间显示最后在线，乙持续在线，未改动中心与乙的计划', hub)
  evidence('A06', '重启后未确认的预演失效', '甲重启后原预演失效，未提交确认，另外两台主机仍无采集计划')
  evidence('A07', '跨目标服务重启核对旧操作', '未提交的恢复预演已过期，已完成的暂停记录仍可查询，未增加确认请求')
}

export async function run(ctx) {
  const { page, host, hub } = ctx
  const script = join(host.home, 'agy')
  const prior = existsSync(script) && readFileSync(script)
  const baseline = calls(host)
  const confirms = []
  const observe = request => {
    if (request.url() !== hub.host.origin + '/api/v1/management') return
    const command = request.postDataJSON()?.command
    if (command?.type === 'confirm') {
      assert.deepEqual(Object.keys(command).sort(), ['id', 'ticket', 'type'])
      confirms.push(command.id)
    }
  }
  page.on('request', observe)
  measureWithFixture(host)
  try {
    await usage(ctx, confirms)
    const saved = await pause(ctx, confirms)
    await quota(ctx, baseline)
    await offline(ctx, saved, confirms)
    assert.equal(calls(host), baseline + 1)
  } finally {
    page.off('request', observe)
    if (prior) writeFileSync(script, prior)
    else unlinkSync(script)
  }
}
