// Transfer real undelivered batches and their opaque cursors. Let normal
// acknowledgement advance the replacement before switching back offline.
import assert from 'node:assert/strict'
import { inspect, state } from './acceptance/evidence.mjs'
import { observe } from './acceptance/handoff-state.mjs'
import { closeManagement } from './pairing-fixture.mjs'
import { checkHistory, install, switchStore } from './handoff-fixture.mjs'
import { ledger, pane, scan } from './ledger-fixture.mjs'
import { until } from './services-fixture.mjs'
import { collect, digest, entries, selected, stale } from './handoff-m03-checks.mjs'

export const grants = ['handoff.sync']
const alternate = 'sync-alt'

function queue({ host }, owner) {
  const read = sql => inspect(host, 'data/' + owner + '/delivery.db', sql)
  const [lane] = read("SELECT node,cursor,staged FROM lanes WHERE app='codex' AND lane='usage'")
  const [progress] = read("SELECT cursor,has_more,deferred FROM usage_progress WHERE app='codex'")
  assert(lane.cursor && lane.staged === null && progress.cursor === lane.cursor)
  const outbox = read('SELECT id,node,app,lane,body,hub_id FROM outbox ORDER BY id')
  const [sequence] = read("SELECT seq FROM sqlite_sequence WHERE name='outbox'")
  const destination = state({ host }, 'management.delegation.v1').destination
  assert(outbox.every(row => row.hub_id === destination && row.node === lane.node &&
    row.app === 'codex' && row.lane === 'usage' && row.id <= sequence.seq))
  const [quarantine] = read('SELECT count(*) AS n FROM quarantine')
  assert.equal(quarantine.n, 0)
  return {
    ...observe(host, owner), cursor_sha256: digest(lane.cursor), sequence: sequence.seq,
    progress_sha256: digest(progress), batches: outbox.map(row => ({ id: row.id, sha256: digest(row) })),
  }
}

async function delivered(hub, target, owner, expected) {
  await until(() => queue(target, owner).batches.length === 0, 'Outstanding delivery after reconnection')
  const rows = entries(target)
  assert.equal(rows.length, expected.length)
  assert.equal(new Set(rows.map(row => row.metric.usage.id)).size, rows.length)
  assert.deepEqual(rows.map(row => row.metric.usage.input).sort((a, b) => a - b), expected)
  assert.equal(digest(entries(hub)), digest(rows))
}

export async function run(hub, target) {
  const { page, host } = target
  await install(page, alternate, ['telemetry.compare', 'telemetry.ingest', 'quota.collect', 'quota.query'])
  await closeManagement(page)
  await stale(hub, target, 'sync', alternate, () => collect(target, 13))
  await delivered(hub, target, 'sync', [13])
  const initial = queue(target, 'sync')
  await hub.host.stop()
  await collect(target, 41)
  await collect(target, 53)
  const original = queue(target, 'sync')
  assert.notEqual(original.cursor_sha256, initial.cursor_sha256)
  assert.deepEqual(original.batches.map(row => row.id), [initial.sequence + 1, initial.sequence + 2])
  const ui = await ledger(page)
  await pane(ui, '投递与隔离')
  await ui.getByText('2 批待传', { exact: true }).waitFor()
  console.log('  offline', JSON.stringify(original))
  await switchStore(page, 'sync', 'sync', alternate, { count: original.count, displaced: 0 })
  selected(target, alternate, 'sync')
  assert.deepEqual(queue(target, alternate), original)
  assert.deepEqual(queue(target, 'sync'), original)
  await hub.host.start()
  await delivered(hub, target, alternate, [13, 41, 53])
  await hub.host.stop()
  const current = queue(target, alternate)
  assert.deepEqual(queue(target, 'sync'), original)
  assert.equal(current.count, original.count - 2)
  assert.equal(current.cursor_sha256, original.cursor_sha256)
  assert.equal(current.sequence, original.sequence)
  await switchStore(page, 'sync', alternate, 'sync', { count: current.count, displaced: original.count, overwrite: true })
  selected(target, 'sync', alternate)
  assert.deepEqual(queue(target, 'sync'), current)
  assert.deepEqual(queue(target, alternate), current)
  console.log('  returned', JSON.stringify(current))
  await closeManagement(page)
  await scan(page)
  const duplicate = queue(target, 'sync')
  assert.equal(duplicate.sequence, original.sequence)
  assert.deepEqual(duplicate.batches, [])
  await collect(target, 61)
  const fresh = queue(target, 'sync')
  assert.deepEqual(fresh.batches.map(row => row.id), [original.sequence + 1])
  await hub.host.start()
  await delivered(hub, target, 'sync', [13, 41, 53, 61])
  checkHistory(host, ['private-refresh-text', host.home])
  console.log('  delivered', JSON.stringify({ count: entries(hub).length, sha256: digest(entries(hub)),
    last_sequence: fresh.sequence }))
}
