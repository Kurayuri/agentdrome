// A held loopback response keeps the first reservation open. Assert the
// second decision in the independent caller ledger before releasing it.
import assert from 'node:assert/strict'
import { button } from '../identity-fixture.mjs'
import { connectInstance, instance, openInstances, sendText, stopInstance } from '../instances-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { openProviders } from '../providers-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { reconfirm, startProxy } from './development.mjs'
import { inspect } from './evidence.mjs'

const caller = 'w16-admission'
const file = 'data/callers/callers.sqlite3'
const audit = host => inspect(host, file, `
  SELECT a.reason, c.outcome FROM audit a JOIN claims c USING(attempt)
  WHERE a.app = 'codex' AND a.caller = ? ORDER BY a.seq`, caller)
const grant = host => inspect(host, file,
  "SELECT used, enabled, json_extract(policy, '$.revision') AS revision FROM callers WHERE app = 'codex' AND caller = ?", caller)[0]

export async function simulation(ctx) {
  const { page, hub, development } = ctx
  const before = development?.server.calls.length
  await ctx.go(hub)
  await page.getByRole('navigation').getByRole('link', { name: '分析看板', exact: true }).click()
  await page.getByRole('combobox', { name: '报表视图' }).selectOption('simulation')
  const policy = page.getByRole('region', { name: '策略对照' })
  const compare = async expected => {
    await button(page, '运行离线比较').click()
    const rows = policy.locator('tbody tr')
    await rows.nth(2).waitFor()
    assert.equal(await rows.count(), 3)
    assert.deepEqual((await rows.nth(2).locator('td').allTextContents()).slice(2, 5), expected)
  }
  await compare(['1', '0.00015', '1'])
  await page.getByLabel('候选 3 的初始余量').fill('250')
  await policy.waitFor({ state: 'hidden' })
  await page.getByLabel(/补齐候选 3 单价/).check()
  await compare(['0', '0.00055', '0'])
  await page.getByRole('combobox', { name: '目标应用' }).selectOption('agy')
  await compare(['1', '0.00015', '1'])
  assert.equal(development?.server.calls.length, before)
  ctx.evidence('B12', '在中心本机运行合成路由比较', '三种策略计算完成。余量与价格变化后，自适应策略切换数从 1 降为 0，切换应用后恢复初始样本', hub)
  await ctx.go()
}

export async function limits(ctx) {
  const { page, host, development: { label, model, server } } = ctx
  const before = server.calls.length
  const panel = await openProviders(page, '路由与启动')
  const state = panel.getByText(/代理已就绪 · |代理已暂停，需重新核对 · /)
  await state.waitFor()
  if ((await state.innerText()).includes('暂停')) {
    await reconfirm(ctx)
    await openProviders(page, '路由与启动')
  }
  await button(panel, '新增调用方').click()
  await panel.getByLabel('调用方 ID').fill(caller)
  await panel.getByLabel('并发上限').fill('1')
  await panel.getByLabel('每日尝试次数').fill('2')
  await button(panel, '预览调用限额').click()
  await review(page, { expected: [caller, model, 'providers.callers'] })
  const group = panel.getByRole('group', { name: caller, exact: true })
  await group.getByText(/修订 1 · 可用/).waitFor()
  assert.equal(grant(host).used, 0)
  await closeManagement(page)
  await startProxy({ ...ctx, development: { ...ctx.development, caller } })
  const row = instance(page, label)
  const release = server.holdResponses()
  try {
    await sendText(page, label, 'W16 申请两个并发位置')
    await until(() => audit(host).some(item => item.reason === 'concurrency'), 'No concurrent decision')
    assert.equal(grant(host).used, 1)
    assert.equal(audit(host).filter(item => item.outcome === 'pending').length, 1)
  } finally {
    release()
  }
  await row.getByText(/模拟上游已完成 \/ 代理返回|代理返回 \d+ \/ 模拟上游已完成/).waitFor()
  assert.equal(server.calls.length, before + 1)
  await sendText(page, label, 'W16 本日末次')
  await row.getByText('模拟上游已完成', { exact: true }).waitFor()
  await sendText(page, label, 'W16 超预算请求')
  await row.getByText(/^代理返回 \d+$/).waitFor()
  assert.equal(grant(host).used, 2)
  assert.equal(server.calls.length, before + 2)
  assert.deepEqual(audit(host).map(item => [item.reason, item.outcome]), [
    ['reserved', 'success'], ['concurrency', 'denied'], ['reserved', 'success'], ['budget', 'denied'],
  ])
  await openProviders(page, '请求路径')
  await panel.getByLabel('查看调用方准入记录').selectOption(caller)
  const history = panel.getByRole('region', { name: '路由记录' })
  await history.getByText('并发已满').waitFor()
  await history.getByText('今日次数已用完').waitFor()
  assert.equal(await history.getByText('未放行').count(), 2)
  assert.equal(await history.getByText('成功').count(), 2)
  await button(panel, '路由与启动').click()
  const revoke = async revision => {
    const before = grant(host)
    assert.equal(before.revision, revision - 1)
    assert.equal(before.enabled, 1)
    await button(group, '撤销调用方').click()
    // Observe the one confirmation independently of the UI readback.
    // Never repeat the write if the readback is slow or unavailable.
    const [reply] = await Promise.all([
      page.waitForResponse(response => response.url().endsWith('/api/v1/management') &&
        response.request().postDataJSON().command?.type === 'confirm'),
      review(page, { expected: [caller, 'providers.callers'] }),
    ])
    const saved = grant(host)
    assert(reply.ok(), 'Caller revocation response HTTP ' + reply.status() + ', saved revision ' + saved.revision)
    const { operation, result } = await reply.json()
    assert.equal(operation.action, 'providers.revoke')
    assert.equal(operation.state, 'succeeded', 'Caller revocation receipt disagrees at saved revision ' + saved.revision)
    assert.equal(result.revision, revision)
    assert.equal(result.enabled, false)
    assert.equal(saved.revision, revision)
    assert.equal(saved.enabled, 0)
    assert.equal(saved.used, before.used)
    await group.getByText(new RegExp('修订 ' + revision + ' · 已撤销')).waitFor()
  }
  await revoke(2)
  await button(group, '调整限额').click()
  await panel.getByLabel('每日尝试次数').fill('3')
  await button(panel, '预览调用限额').click()
  await review(page, { expected: [caller, 'providers.callers'] })
  await group.getByText(/修订 3 · 可用/).waitFor()
  assert.equal(grant(host).used, 2)
  await openInstances(page)
  await connectInstance(page, label)
  const denied = row.getByText(/^代理返回 \d+$/)
  const blocked = await denied.count()
  await sendText(page, label, 'W16 持有旧授权')
  await denied.nth(blocked).waitFor()
  assert.equal(server.calls.length, before + 2)
  assert.equal(grant(host).used, 2)
  await stopInstance(page, label)
  await openProviders(page, '路由与启动')
  await revoke(4)
  assert.equal(grant(host).enabled, 0)
  await closeManagement(page)
  ctx.evidence('B12', '并发、每日限额、准入审计与旧授权不复活',
    '并发 1、日额 2 的四次初始尝试中，上游只收到两次。并发与日额分别拒绝一次，页面和账本一致。撤回后扩额重授，旧进程仍无法发送，已用次数保持为 2')
}
