// D04, D05, D07. Every write uses the same visible, authenticated hub page.
// The only file inputs are synthetic offline media and native usage logs.
import assert from 'node:assert/strict'
import { button } from '../identity-fixture.mjs'
import { archived, checkBackup, covered, knownId, knownMedia, ledger, media, pane,
  retryId, retryModel, retryTime, scan } from '../ledger-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { inspect } from './evidence.mjs'
import { samples, usageFile } from './refresh.mjs'

export const grants = ['ledger.archives', 'ledger.backup', 'ledger.recover', 'ledger.read',
  'ledger.compact', 'ledger.purge', 'ledger.retry', 'refresh.read', 'refresh.usage']

const book = (host, sql, ...args) => inspect(host, 'data/telemetry/ledger.db', sql, ...args)
const queue = (host, sql, ...args) => inspect(host, 'data/sync/delivery.db', sql, ...args)
const records = host => book(host, 'SELECT body FROM entries ORDER BY node,kind,app,id').map(r => JSON.parse(r.body))
const draft = page => page.getByRole('dialog', { name: '核对管理操作', exact: true })
const belonging = row => row.node === archived
const tracked = host => samples(host, 'usage', 'codex').filter(belonging)

function totals(rows) {
  const aggregate = { input: 0, output: 0, cache_read: 0, cache_write: 0, unknown: 0, cost: 0n }
  for (const { metric: { usage: item } } of rows) {
    for (const key of ['input', 'output', 'cache_read', 'cache_write']) aggregate[key] += item[key]
    if (item.cost_kind === 'unknown') aggregate.unknown += item.requests
    else {
      const [whole, fraction = ''] = item.cost_usd.split('.')
      aggregate.cost += BigInt(whole + fraction.padEnd(18, '0'))
    }
  }
  return aggregate
}

const expected = { input: 68, output: 16, cache_read: 12, cache_write: 10, unknown: 2, cost: 8642000000000002n }

async function archive(ctx, ui, node) {
  const { page, host, evidence } = ctx
  const hashes = media(host, node)
  const receipt = ui.getByRole('region', { name: '备份与恢复回执' })
  const recover = name => button(ui.getByRole('row').filter({ hasText: name + '.jsonl' }), '预演恢复').click()
  await button(ui, '回读账本').click()
  await recover('w16-media')
  await review(page, { expected: [hashes.valid, '新增 7', '冲突 0'], privateText: host.home })
  await receipt.getByText('已通过', { exact: true }).waitFor()
  const restored = records(host)
  assert.equal(tracked(host).length, 4)
  assert.deepEqual(totals(tracked(host)), expected)
  assert.equal(samples(host, 'usage', 'codex').filter(r => r.node === covered).length, 1)
  assert(restored.some(row => row.node === node && row.metric.usage?.id === retryId))
  await ui.getByLabel('备份名').fill('w16-export')
  await button(ui, '创建完整备份').click()
  await review(page, { expected: [node, 'w16-export.jsonl', '内容 SHA-256'], privateText: host.home })
  await receipt.getByText('已通过', { exact: true }).waitFor()
  const { header, entries, footer } = checkBackup(host, 'w16-export')
  await receipt.getByText(footer.sha256, { exact: true }).waitFor()
  assert.equal(header.node, node)
  assert.deepEqual(entries, restored)
  await recover('w16-export')
  await review(page, { expected: [footer.sha256, '新增 0', '重复 ' + entries.length, '冲突 0'] })
  await receipt.getByText('已通过', { exact: true }).waitFor()
  assert.deepEqual(records(host), restored)
  evidence('D04', '从页面恢复缺失项，再备份并回读校验；重复导入不重记',
    '恢复 7 项，独立复算备份摘要、全部账本行和来源节点，重复导入后账本逐项相同')
  await recover('w16-conflict')
  await draft(page).getByText(/已有记录与备份冲突/).waitFor()
  assert(await button(draft(page), '确认执行').isDisabled())
  assert(!await button(draft(page), '再次验证').isVisible())
  await review(page, { expected: [hashes.conflict, '冲突 1'], cancel: true })
  assert.deepEqual(records(host), restored)
  evidence('D04', '一条冲突阻止整批合并，金额和四类 Token 原样保留',
    '新增与冲突混合备份无法批准。独立读取金额 0.008642000000000002、未知 2 次、四类 Token 68 / 16 / 12 / 10')
}

async function maintain(ctx, ui, node) {
  const { page, host, evidence } = ctx
  await pane(ui, '来源与维护')
  await ui.getByText('核对报表排除项').click()
  const excluded = ui.getByRole('row').filter({ hasText: '已计入日汇总' })
    .filter({ hasText: covered })
  await excluded.getByText('covered-detail', { exact: true }).waitFor()
  await excluded.getByText('daily', { exact: true }).waitFor()
  await ui.getByLabel('来源节点 ID').fill(archived)
  await ui.getByLabel('UTC 起始日').fill('2024-02-28')
  await ui.getByLabel('UTC 截止日（不含）').fill('2024-02-29')
  await button(ui, '核对来源').click()
  await ui.getByText('核对用量与金额').click()
  await ui.getByText('0.008642000000000002', { exact: true }).first().waitFor()
  const unaffected = () => records(host).filter(row => !belonging(row))
  const control = unaffected()
  const markers = () => records(host).filter(row => belonging(row) && row.metric.retired)
  const maintain = async (mode, cancel) => {
    const original = records(host)
    const label = mode === 'compact' ? '压缩为日汇总' : '清理所选记录'
    await ui.getByRole('combobox', { name: '处理方式' }).selectOption(mode)
    await ui.getByRole('combobox', { name: '渠道' }).selectOption('sessions')
    await button(ui, '预演账本维护').click()
    await review(page, { cancel, expected: [node, archived, label, '2024-02-28', '2024-02-29',
      '输入 Token', '输出 Token', '缓存读取', '缓存写入', '费用未知请求', '0.008642000000000002'] })
    if (cancel) assert.deepEqual(records(host), original)
    else {
      await ui.getByRole('region', { name: '维护回执' }).getByText(/回读校验通过/).waitFor()
      assert.deepEqual(unaffected(), control)
      assert(markers().length >= 4)
    }
  }
  await maintain('compact', true)
  await maintain('compact', false)
  assert(tracked(host).length > 0 && tracked(host).length < 4)
  assert(tracked(host).every(row => row.metric.usage.end))
  assert.deepEqual(totals(tracked(host)), expected)
  evidence('D05', '执行节点和来源节点独立核对，取消压缩不写，确认只处理单个 UTC 日',
    '按来源压缩 4 行，逐项核对四类 Token、金额、未知计数和其余全部账本行均不变')
  await maintain('purge', true)
  await maintain('purge', false)
  assert.deepEqual(tracked(host), [])
  evidence('D05', '清理单独预演、取消、确认，保留配额和去重标记',
    '所选来源的当日用量清空，原明细标记保留，其他来源和配额逐项不变')
}

async function retry(ctx, node) {
  const { page, host, evidence } = ctx
  const inLedger = machine => samples(machine, 'usage', 'codex')
    .filter(row => row.node === node && row.metric.usage.id === retryId)
  const central = () => inLedger(ctx.hub.host)
  const cursor = () => queue(host, "SELECT cursor FROM lanes WHERE node=? AND app='codex' AND lane='usage'", node)[0]?.cursor
  const pending = () => queue(host, "SELECT id FROM outbox WHERE node=? AND app='codex' AND lane='usage'", node)
  const batch = () => queue(host, "SELECT seq FROM sqlite_sequence WHERE name='outbox'")[0].seq
  const isolated = () => queue(host, "SELECT id,position,digest FROM quarantine WHERE node=? AND app='codex' AND lane='usage'", node)
  const open = async () => {
    const ui = await ledger(page)
    await pane(ui, '投递与隔离')
    return ui
  }
  const upstream = tokens => usageFile(host, 'w16-retry', retryTime, tokens, retryModel)
  // The hub already has this source record in a v1 backup. Delivery of the
  // identical measurement must drain the queue without duplicating the bill.
  const hash = knownMedia(ctx.hub.host, node)
  await ctx.go(ctx.hub)
  const center = await ledger(page)
  await button(center.getByRole('row').filter({ hasText: 'w16-known.jsonl' }), '预演恢复').click()
  await review(page, { expected: [hash, '新增 2', '冲突 0'] })
  await center.getByRole('region', { name: '备份与恢复回执' }).getByText('已通过').waitFor()
  const known = host => samples(host, 'usage', 'codex').filter(row => row.node === node && row.metric.usage.id === knownId)
  const originalRow = known(ctx.hub.host)
  assert.equal(originalRow.length, 1)
  ctx.restoredZero = true
  await ctx.go()
  upstream(17)
  usageFile(host, 'w16-companion', retryTime, 99, retryModel)
  usageFile(host, 'w16-known', retryTime, 77, retryModel)
  await scan(page)
  assert.equal(inLedger(host)[0].metric.usage.input, 91)
  const [first] = isolated()
  assert(first)
  const original = cursor()
  assert(original)
  await until(() => !pending().length && samples(ctx.hub.host, 'usage', 'codex')
    .some(row => row.node === node && row.metric.usage.model === retryModel && row.metric.usage.input === 99),
  'The non-conflicting record was not delivered')
  assert.deepEqual(central(), [])
  assert.equal(known(host).length, 1)
  assert.deepEqual(known(ctx.hub.host), originalRow)
  evidence('D07', '中心已有同一来源、事件与修订时，重复投递不增加账单',
    '先在中心恢复合成记录，再由目标同步同一记录和新记录。待传清空，新记录入账，重复记录逐项不变', ctx.hub)
  let ui = await open()
  const select = ui => button(ui.getByRole('row').filter({ hasText: '#' + first.id }), '重试入账').click()
  await select(ui)
  await review(page, { expected: [first.digest, '原批次位置 ' + first.position], cancel: true, privateText: retryId })
  assert.deepEqual(isolated(), [first])
  assert.equal(cursor(), original)
  await closeManagement(page)
  evidence('D07', '页面可核对来源、排除原因、待传和原位隔离记录',
    '日汇总覆盖一条明细。同批另一条已投递，冲突记录单独隔离，取消重试后游标、摘要和隔离项未变')

  for (const value of [181, 17]) {
    upstream(value)
    await scan(page)
    assert.equal(inLedger(host)[0].metric.usage.input, value)
    await until(() => !pending().length && central()[0]?.metric.usage.input === value, 'A new revision did not reach the hub')
  }
  assert.equal(central().length, 1)
  assert(central()[0].metric.usage.revision > 1)
  assert.deepEqual(central(), inLedger(host))
  const settled = cursor()
  assert.notEqual(original, settled)
  const lastBatch = batch()
  ui = await open()
  await select(ui)
  await review(page, { expected: [first.digest, '更高修订', '不追加投递'], privateText: retryId })
  await ui.getByText(/已移除被更高修订取代的隔离项/).waitFor()
  await button(ui, '回读账本').click()
  await ui.getByText('本页没有隔离记录。').waitFor()
  assert.deepEqual(isolated(), [])
  assert.deepEqual(pending(), [])
  assert.equal(cursor(), settled)
  assert.equal(batch(), lastBatch)
  assert.equal(central().length, 1)
  assert.deepEqual(central(), inLedger(host))
  evidence('D07', '只重试已核对的一条。已被更高修订取代的旧项不能重新投递',
    '两次修订后中心仅保留一条。显式重试移除隔离，目标游标、投递批次号和中心记录未变')
  await closeManagement(page)
}

export async function run(ctx) {
  const ui = await ledger(ctx.page)
  const node = (await ui.getByText(/^执行节点 /).innerText()).split(' · ').at(-1)
  assert(node)
  await archive(ctx, ui, node)
  await maintain(ctx, ui, node)
  await closeManagement(ctx.page)
  await retry(ctx, node)
}
