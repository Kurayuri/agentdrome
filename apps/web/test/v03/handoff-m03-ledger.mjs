// At the time of the interruption the first page is durable and the next
// restore call is inside the alternate process. No host database is edited.
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { inspect as read } from './acceptance/evidence.mjs'
import { button, loginAdmin } from './identity-fixture.mjs'
import { closeManagement, management, review } from './pairing-fixture.mjs'
import { inspect, open, publish, upload } from './plugins-fixture.mjs'
import { ledger } from './ledger-fixture.mjs'
import { until } from './services-fixture.mjs'
import { checkHistory, snapshot, switchStore } from './handoff-fixture.mjs'
import { collect, digest, entries, operations, pending, selected, sha, stale } from './handoff-m03-checks.mjs'
import { alternate, destination, media, path, specimen, totals, traces, verifyPages } from './handoff-m03-pages.mjs'

// Manual scans use the reviewed local telemetry program. Exercise incremental
// ingest through a paired sender while the hub uses the replacement ledger.
export const local = true
export const grants = []
const stamp = host => read(host, 'data/telemetry/ledger.db', 'SELECT stamp FROM metadata')[0].stamp
const equal = (a, b) => assert.equal(digest(a), digest(b), 'Ordered ledger rows differ')

async function seed({ page, host }) {
  const { rows, sha256 } = media(host)
  const ui = await ledger(page)
  await button(ui, '回读账本').click()
  await button(ui.getByRole('row').filter({ hasText: 'm03-media.jsonl' }), '预演恢复').click()
  await review(page, { expected: [sha256, '新增 205', '冲突 0'], privateText: host.home })
  await ui.getByRole('region', { name: '备份与恢复回执' }).getByText('已通过', { exact: true }).waitFor()
  return rows
}

// Staging one page does not change the published target snapshot. Both
// attempts must show the same empty destination in the actual comparison.
async function previewEmpty({ page, host }) {
  const submit = await snapshot(page, 'telemetry', alternate, { overwrite: false })
  const table = management(page).getByRole('table', { name: '快照差异' })
  const hashes = await table.getByRole('row').filter({ hasText: '快照摘要' }).getByRole('cell').allTextContents()
  assert.deepEqual(hashes, [sha(stamp(host)), sha('0'.repeat(32))])
  await submit.click()
}

async function interrupt(target, program, original) {
  const { page, host } = target
  await previewEmpty(target)
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  const draft = operations(target, 'telemetry').at(-1)
  assert.equal(draft.state, 'preview')
  const marker = path(host, 'attempt')
  await Promise.all([review(page, { expected: [program.sha256] }), (async () => {
    await until(() => existsSync(marker) && readFileSync(marker, 'utf8') === 'blocked', 'Page 2 never started')
    assert.equal(operations(target, 'telemetry').at(-1).state, 'running')
    await host.stop('SIGKILL')
  })()])
  equal(destination(host).stage.rows, original.slice(0, 100))
  assert.equal(destination(host).rows.length, 0)
  await host.start()
  await loginAdmin(page, host)
  const panel = management(page)
  await button(page, '管理中心').click()
  await button(panel, '操作记录').click()
  await panel.getByPlaceholder('输入完整 ID').fill(draft.id)
  await button(panel, '查询操作').click()
  await panel.getByText('操作 ID · ' + draft.id, { exact: true }).waitFor()
  await panel.getByText('服务中断，执行结果尚未核实。').waitFor()
  await panel.getByText(/系统不会自动重发/).waitFor()
  const interrupted = operations(target, 'telemetry').at(-1)
  assert.equal(interrupted.id, draft.id)
  assert.equal(interrupted.state, 'unknown')
  assert.equal(interrupted.error, 'host_interrupted')
  assert.equal(traces(host).filter(event => event.op === 'restore').length, 1)
  equal(entries(target), original)
  selected(target, 'telemetry', alternate)
  console.log('  interrupted after first page, original active and operation not replayed')
}

async function corrupt(target, program, original) {
  const { page, host } = target
  await previewEmpty(target)
  await review(page, { expected: [program.sha256] })
  await management(page).getByText(/操作未完成/).waitFor()
  const log = traces(host)
  assert(log.slice(-3).every(event => event.op === 'export'))
  verifyPages('rejected independent readback', log.slice(-3), original, { corrupt: true })
  assert.equal(operations(target, 'telemetry').at(-1).state, 'failed')
  equal(entries(target), original)
  equal(destination(host).rows, original)
  selected(target, 'telemetry', alternate)
}

export async function run(target, sender) {
  const { host, page } = target
  const program = specimen()
  const fixture = await seed(target)
  const expected = totals(fixture)
  const { revision_sha256, ...amounts } = expected
  assert.deepEqual(amounts, {
    rows: 205, input: 41410, output: 21320, cache_read: 21730, cache_write: 615, unknown: 69, zero: 68,
    cost_usd_e18: '293828000000000068', recorded_usd_e18: '146914000000000034',
    estimated_usd_e18: '146914000000000034',
  })
  console.log('  imported revision series 1–7', revision_sha256)
  assert.deepEqual(totals(entries(target)), expected)
  await open(page)
  await upload(page, program)
  await inspect(page, program)
  await publish(page, program)
  await closeManagement(page)
  await stale(target, target, 'telemetry', alternate, async () => {
    await collect(sender, 23)
    await until(() => pending(sender) === 0 && entries(target).length === fixture.length + 1,
      'Initial delivery not acknowledged')
  })
  const original = entries(target)
  assert.equal(original.length, fixture.length + 1)
  assert.deepEqual(totals(original.filter(row => row.node === 'm03-source')), expected)
  const first = stamp(host)
  console.log('  original', JSON.stringify(totals(original)))
  await interrupt(target, program, original)
  await corrupt(target, program, original)
  await switchStore(page, 'telemetry', 'telemetry', alternate, { count: original.length,
    displaced: original.length, overwrite: true })
  selected(target, alternate, 'telemetry')
  const log = traces(host)
  const start = log.findLastIndex(event => event.op === 'restore' && !event.offset)
  assert(start >= 0)
  const source = log.slice(start, start + 3)
  assert(source.every(event => event.op === 'restore' && event.snapshot === first))
  const verified = verifyPages('source acknowledgements', source, original)
  const reread = log.slice(start + 3, start + 6)
  assert(reread.every(event => event.op === 'export'))
  assert.deepEqual(verifyPages('target readback', reread, original), verified)
  equal(destination(host).rows, original)
  await closeManagement(page)
  await collect(sender, 37)
  await until(() => pending(sender) === 0 && destination(host).rows.length === original.length + 1,
    'Replacement ledger did not acknowledge incremental delivery')
  const current = destination(host)
  assert.notEqual(current.snapshot, first)
  assert.equal(current.rows.length, original.length + 1)
  const prior = new Set(original.map(row => digest([row.node, row.metric.usage.id])))
  const existing = row => prior.has(digest([row.node, row.metric.usage.id]))
  const added = current.rows.filter(row => !existing(row))
  assert.equal(added.length, 1)
  assert.equal(added[0].metric.usage.input, 37)
  equal(current.rows.filter(existing), original)
  equal(entries(target), original)
  await switchStore(page, 'telemetry', alternate, 'telemetry',
    { count: current.rows.length, displaced: original.length, overwrite: true })
  selected(target, 'telemetry', alternate)
  const last = traces(host)
  const end = last.findLastIndex(event => event.op === 'export' && event.offset === 200)
  assert(end >= 2)
  const pages = last.slice(end - 2, end + 1)
  assert(pages.every(p => p.op === 'export' && p.snapshot === current.snapshot))
  verifyPages('reverse transfer', pages, current.rows)
  assert.equal(stamp(host), current.snapshot)
  equal(entries(target), current.rows)
  assert.deepEqual(totals(entries(target)), { ...expected, rows: 207, input: 41470, output: 21328,
    cache_read: 21736, unknown: 71, revision_sha256: totals(current.rows).revision_sha256 })
  await closeManagement(page)
  equal(entries(sender), current.rows.filter(row => row.node !== 'm03-source'))
  checkHistory(host, ['private-refresh-text', host.home])
  console.log('  returned', JSON.stringify(totals(entries(target))))
}
