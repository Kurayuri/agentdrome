// E06–E08. The control node has a synthetic signed-in client and an existing
// report. Every spend and network grant is made on the original hub page.
import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { arm, automation, awaitLaunch, consent, desktop, prepareSubscription, read } from '../automation-fixture.mjs'
import { button } from '../identity-fixture.mjs'
import { management, review } from '../pairing-fixture.mjs'
import { selectTarget } from '../refresh-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { inspect, state } from './evidence.mjs'

export const otherGrants = ['refresh.read', 'refresh.network', 'refresh.record', 'notifications.read',
  'probes.read', 'probes.check', 'probes.arm', 'probes.run', 'probes.stop']

export async function installation(ctx) {
  ctx.desktop = await desktop(ctx.context)
  return { other: {
    async prepare(host, env) { ctx.cleanup(await prepareSubscription(host, env)) },
  } }
}

async function checkReport(ctx, pane) {
  const { page, other, evidence } = ctx
  const { host } = other
  const leaked = []
  const watch = req => {
    if (req.postData()?.includes('unreviewed private text')) leaked.push(req.method())
  }
  page.on('request', watch)
  try {
    await button(pane, '检查已有配额窗口').click()
    await pane.getByText(/无法核实窗口/).waitFor()
    await button(pane, 'lmfpd').click()
    await pane.getByLabel('报告请求模型').fill('test-a')
    await pane.getByLabel('已有指纹报告').setInputFiles(join(host.home, 'report.json'))
    await button(pane, '判读已有指纹报告').click()
    await pane.getByText(/指纹不匹配.*未发起模型请求/).waitFor()
    assert.deepEqual(leaked, [])
    assert.deepEqual(read(host, 'launches'), [])
    assert.deepEqual(read(host, 'measurements'), [])
    evidence('E06', '已有报告和缺失的配额窗口只做离线判定',
      '无样本拒绝推断，已有报告显示指纹不匹配，未上传正文，模型及配额调用均为零', other)
  } finally {
    page.off('request', watch)
  }
}

async function checkBudget({ page, other }, pane) {
  // The first attempt leaves one allowed run but no money. Wait for the
  // scheduler to cross the minimum interval before testing a manual check.
  await pane.getByText('尝试 1 / 2 次', { exact: true }).waitFor()
  await pane.getByText('预扣 $0.01 / $0.01', { exact: true }).waitFor()
  const blocked = pane.getByRole('row').filter({ hasText: '当日预算不足' }).filter({ hasText: '已跳过' })
  await blocked.first().waitFor({ timeout: 95_000 })
  const { plan, attempted } = state(other, 'probes.v1').lanes.lmfpd
  const { every, max_runs, cost_microusd, daily_microusd } = plan.config
  assert.deepEqual([every, max_runs, cost_microusd, daily_microusd], [60, 2, 10000, 10000])
  const skipped = () => state(other, 'probes.v1').history.filter(row => row.kind === 'lmfpd' &&
    row.status === 'skipped' && row.reason === 'budget_exhausted')
  const first = skipped()
  assert.equal(first.length, 1)
  await consent(pane).check()
  await button(pane, '按已授权计划检查一次').click()
  await review(page, { expected: ['不满足执行条件'] })
  await blocked.nth(1).waitFor()
  const [manual, scheduled] = skipped()
  assert.equal(scheduled.id, first[0].id)
  assert.notEqual(manual.id, scheduled.id)
  for (const row of [manual, scheduled]) {
    assert(row.started_at >= attempted + every)
    assert.equal(row.reserved_microusd, 0)
  }
}

async function checkSchedule(ctx, pane) {
  const { page, other, evidence } = ctx
  const { host } = other
  await arm(page, pane, true, 2)
  assert.deepEqual(read(host, 'launches'), [])
  // UTC rollover really does reset the allowance. Run both checks on one day.
  const remaining = 86_400_000 - Date.now() % 86_400_000
  if (remaining < 120_000) await delay(remaining)
  await arm(page, pane, false, 2)
  await awaitLaunch(host, 'lmfpd')
  await button(pane, '刷新探测状态').click()
  await pane.getByRole('button', { name: /查看探测记录/ }).click()
  await pane.getByRole('cell').filter({ hasText: /指纹不匹配/ }).first().waitFor()
  await checkBudget(ctx, pane)
  await button(pane, '停止后续探测').click()
  await review(page, { expected: ['保留预扣'] })
  await pane.getByText(/尚未授权/).waitFor()
  const saved = state(other, 'probes.v1')
  const { plan, reserved, runs } = saved.lanes.lmfpd
  assert.deepEqual([plan, reserved, runs], [null, 10000, 1])
  assert.deepEqual(read(host, 'launches'), ['lmfpd'])
  assert.deepEqual(read(host, 'measurements'), [])
  const audit = inspect(host, 'host.sqlite3', 'SELECT entry FROM audit')
  assert(!/unreviewed private text|private-marker/.test(JSON.stringify([audit, saved])))
  evidence('E07', '取消不发起探测，独立授权和每日预算生效，停止后保留已用记录',
    '每日限两次，合成客户端只启动一次。间隔满 60 秒后，自动和手动检查均因当日预算不足跳过。停止计划后保留预扣 10000 微美元，审计不含正文', other)
}

async function repeatLow({ page, other }) {
  // Wait for the same condition to be processed twice. A checked box alone
  // does not establish that a fresh low-quota reading reached the notifier.
  const node = state(other, 'identity').id
  const receipt = () => page.evaluate(id => {
    const key = Object.keys(localStorage).find(key =>
      key.startsWith('agentdrome.notifications.v1.') && key.endsWith('.' + id + '.quota'))
    return key && JSON.parse(localStorage.getItem(key))
  }, node)
  const first = await receipt()
  assert.equal(first.active.length, 1)
  const [response] = await Promise.all([
    page.waitForResponse(reply => {
      if (!reply.ok() || !reply.url().endsWith('/api/v1/management')) return false
      const req = reply.request().postDataJSON()
      return req.node === node && req.command?.action === 'notifications.status'
    }),
    button(management(page), '重新核对').click(),
  ])
  const { result } = await response.json()
  assert.equal(Object.values(result.quota.low).filter(value => value === true).length, 1)
  await until(async () => (await receipt()).at > first.at, 'Second low quota observation not processed')
  assert.deepEqual((await receipt()).active, first.active)
}

async function checkNotifications(ctx) {
  const { page, other, desktop: alerts, evidence } = ctx
  const { host } = other
  const panel = management(page)
  const low = panel.getByRole('checkbox', { name: '低额度', exact: true })
  assert.deepEqual(alerts, [])
  await low.check()
  await panel.getByText('浏览器已允许通知。', { exact: true }).waitFor()
  assert.deepEqual(alerts, ['desktop:granted'])
  assert.deepEqual(read(host, 'measurements'), [])
  await button(panel, '用量与配额').click()
  const quota = panel.getByRole('region', { name: '用量与配额', exact: true })
  await quota.getByRole('combobox', { name: '采集应用' }).selectOption('codex')
  writeFileSync(join(host.home, 'low'), '')
  await button(await selectTarget(quota), '刷新所选并入账').click()
  await review(page, { expected: ['联网并记录'] })
  await until(() => alerts.length >= 2, 'Missing low quota desktop notification')
  await repeatLow(ctx)
  const pane = await automation(page)
  await button(pane, '检查已有配额窗口').click()
  await pane.getByText(/可用窗口 0/).waitFor()
  await ctx.go(ctx.hub)
  await automation(page)
  assert(!await low.isChecked())
  await ctx.go(other)
  await automation(page)
  assert(await low.isChecked())
  await low.uncheck()
  assert.deepEqual(alerts, ['desktop:granted', 'desktop:Agentdrome · 低额度'])
  assert.deepEqual(read(host, 'measurements'), ['quota'])
  assert.deepEqual(read(host, 'launches'), ['lmfpd'])
  evidence('E06', '刷新后只判读已有配额', '已消耗 98% 和 5% 的两条记录均不符合空窗口条件，未再次联网或启动模型', other)
  evidence('E08', '浏览器显式许可，目标偏好隔离，重复观察不重复发送',
    '仅乙获准。重新核对后浏览器再次记录同一低额度条件，模拟桌面仅提醒一次。手动刷新一次，切换节点核实偏好后已关闭', other)
}

export async function run(ctx) {
  await ctx.go(ctx.other)
  const pane = await automation(ctx.page)
  await checkReport(ctx, pane)
  await checkSchedule(ctx, pane)
  await checkNotifications(ctx)
}
