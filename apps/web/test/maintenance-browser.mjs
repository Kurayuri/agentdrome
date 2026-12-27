import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

// Both sources are closed, disposable snapshots. They deliberately disagree
// about one receipt. No existing hub/peer ID, account or application data is reused.
const node = 'archive-browser'
const model = 'browser-maintenance-model'
function snapshots(temp) {
  const server = join(temp, 'archive-server.db')
  const client = join(temp, 'archive-client.db')
  // Python's stdlib works on the entire supported Node range.
  execFileSync('python3', [
    '-I',
    '-B',
    '-c',
    `
import sqlite3, sys, time
server, client, model = sys.argv[1:]
now = int(time.time()) - 10
columns = """request_id TEXT, created_at INTEGER, app_type TEXT, model TEXT,
    input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
    cache_creation_tokens INTEGER, input_token_semantics INTEGER, total_cost_usd TEXT"""
with sqlite3.connect(server) as db:
    db.execute(f"CREATE TABLE usage_events(node_id TEXT, {columns})")
    db.execute("INSERT INTO usage_events VALUES('old-node','recorded',?,'codex',?,1,1,0,0,2,'0.125')",
               (now, model))
with sqlite3.connect(client) as db:
    db.execute("CREATE TABLE ledger_meta(id TEXT)")
    db.execute(f"CREATE TABLE proxy_request_logs({columns})")
    db.executemany("INSERT INTO proxy_request_logs VALUES(?,?,?,?,?,?,?,?,?,?)", [
        ('recorded', now, 'codex', model, 1, 1, 0, 0, 2, '9.5'),
        ('free', now+1, 'codex', model, 2, 2, 0, 0, 2, '0'),
        ('unpriced', now+2, 'codex', model, 10, 3, 2, 2, 2, None),
        ('outside-app', now+3, 'agy', model, 11, 4, 0, 0, 2, None),
    ])
`,
    server,
    client,
    model,
  ])
  return [
    { path: client, node },
    { path: server, node_map: { 'old-node': node } },
  ]
}

export async function verifyMaintenance({
  page,
  hub,
  temp,
  nav,
  button,
  quick,
  modal,
  field,
  preview,
  confirm,
  capture,
}) {
  const sources = snapshots(temp)
  const originals = sources.map((s) => readFileSync(s.path))
  const history = () => hub.json('invoke', 'telemetry.history', '--input', JSON.stringify({ node })).result
  const entries = () => Object.fromEntries(history().records.map((row) => [row.id, row]))
  const initial = history()
  assert.equal(initial.records.length, 0)

  async function plan(capability) {
    const [response] = await Promise.all([
      page.waitForResponse(
        (r) => r.url().endsWith('/api/v1/invoke') && r.request().postDataJSON().capability === capability,
      ),
      preview(),
    ])
    const reply = await response.json()
    assert.equal(reply.status, 'preview')
    return reply.result
  }
  async function review() {
    await quick('导入旧账本')
    await field('sources').fill(JSON.stringify(sources))
    await field('review').selectOption('all')
    return plan('telemetry.import')
  }
  const first = await review()
  assert.equal(first.sources.length, 2)
  assert.equal(first.inserted, 4)
  assert.equal(first.conflicts, 1)
  assert.equal(first.verified, 4)
  await modal.getByText('9.5', { exact: true }).first().waitFor()
  await modal.getByText('0.125', { exact: true }).first().waitFor()
  await modal.getByText(node, { exact: true }).first().waitFor()
  assert.deepEqual(history(), initial)
  await capture('ledger-import')
  await confirm()
  const imported = entries()
  assert.equal(Object.keys(imported).length, 4)
  assert.equal(imported.recorded.cost_usd, '0.125')
  assert.equal(imported.free.cost_usd, '0')
  assert.equal(imported.unpriced.cost_kind, 'unknown')
  const retry = await review()
  assert.equal(retry.inserted, 0)
  assert.equal(retry.duplicates, 4)
  await confirm()
  assert.deepEqual(entries(), imported)
  assert.deepEqual(
    sources.map((s) => readFileSync(s.path)),
    originals,
  )

  await quick('设置模型费率')
  const rates = { model, input: '2', output: '4', cache_read: '0.5', cache_write: '1.5' }
  for (const [key, value] of Object.entries(rates)) await field(key).fill(value)
  await preview()
  await confirm()
  await nav('用量与配额')
  await page.getByLabel('筛选来源节点', { exact: true }).selectOption(node)
  await page.getByLabel('筛选应用', { exact: true }).selectOption('codex')
  const row = page.getByRole('row').filter({ hasText: '10 / 3' })
  await row.getByText('缓存读 / 写 2 / 2', { exact: true }).waitFor()
  await button('补齐本页费用').click()
  const quote = await plan('telemetry.reprice')
  assert.equal(quote.scanned, 3)
  assert.equal(quote.skipped.priced, 2)
  assert.equal(quote.repriced, 1)
  assert.equal(quote.estimated_usd, '0.000036')
  assert.equal(quote.changes[0].id, 'unpriced')
  await modal.getByText('0.000036', { exact: true }).first().waitFor()
  assert.deepEqual(entries(), imported)
  await capture('reprice-preview')
  await confirm()

  const after = entries()
  assert.equal(after.unpriced.cost_kind, 'estimate')
  assert.equal(after.unpriced.cost_usd, '0.000036')
  assert.deepEqual(after.unpriced.quote_v2, quote.changes[0].quote_v2)
  for (const id of ['free', 'recorded', 'outside-app']) assert.deepEqual(after[id], imported[id])
  await row.getByText(/\$0\.000036/).waitFor()
  assert.equal(await button('补齐本页费用').count(), 0)
  await button('计量明细', row).click()
  await modal.getByText('计价依据', { exact: true }).waitFor()
  await modal.getByText('0.000003', { exact: true }).waitFor()
  await capture('reprice-detail')
  await button('关闭', modal).click()
}
