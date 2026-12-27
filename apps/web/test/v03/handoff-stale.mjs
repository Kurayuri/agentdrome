// An authenticated hub previews the target's store while its local administrator
// records fresh synthetic usage or quota. Neither tab can edit the other draft.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { until } from './services-fixture.mjs'
import { registry } from './plugins-fixture.mjs'
import { ledger } from './operations-fixture.mjs'
import { panel, samples } from './refresh-fixture.mjs'
import { checkHistory, install, snapshot, switchStore } from './handoff-fixture.mjs'

const step = message => console.log('[handoff-stale] ' + message)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let hub, node

function cursors(target, owner) {
  const db = new DatabaseSync(join(target.state, 'data', owner, 'delivery.db'), { readOnly: true })
  try {
    return db.prepare('SELECT node, app, lane, cursor, staged FROM lanes ORDER BY node, app, lane').all()
  } finally {
    db.close()
  }
}

// The paired node continues delivering in the background. Acknowledging a
// batch changes the snapshot too. Observe the actual delivery before taking
// a *new* plan, never retry a rejected confirmation.
async function delivered(node, hub, kind, app) {
  const db = new DatabaseSync(join(node.state, 'data/sync/delivery.db'), { readOnly: true, timeout: 2000 })
  try {
    const pending = db.prepare('SELECT count(*) AS n FROM outbox')
    await until(() => !pending.get().n, 'The hub did not acknowledge the queued records')
    assert.deepEqual(ledger(hub, kind, app), ledger(node, kind, app))
  } finally {
    db.close()
  }
}

async function rejectStale(family, to, write) {
  const { page } = hub
  await (await snapshot(page, family, to)).click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await node.page.bringToFront()
  await write()
  await page.bringToFront()
  await review(page, { expected: [to], privateText: node.host.home })
  await management(page).getByText(/操作未完成/).waitFor()
  assert(registry(node.host).disabled.includes(to), 'A stale target was selected')
}

try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  hub = await prepareConsole(context, { role: 'hub', name: 'Ledger hub' })
  node = await prepareConsole(context, { role: 'node', name: 'Ledger node' })
  await pairConsoles(hub, node, ['handoff.read', 'handoff.telemetry', 'handoff.sync'])
  await switchTarget(hub.page, node.name)
  const { page, host } = node
  samples(host)
  await install(page, 'alternate-telemetry')
  await install(page, 'sync-alt', ['telemetry.compare', 'telemetry.ingest', 'quota.collect', 'quota.query'])
  await closeManagement(page)
  const ui = await panel(page)
  const receipt = ui.getByRole('status', { name: '本次回执' })
  step('Record usage between preview and confirmation, reject the stale ledger plan')
  await rejectStale('telemetry', 'alternate-telemetry', async () => {
    await button(ui, '扫描用量并入账').click()
    await review(page)
    await receipt.getByText(/本次处理 1 条/).waitFor()
  })
  await delivered(host, hub.host, 'usage', 'codex')
  const saved = ledger(host, 'usage', 'codex')
  assert.deepEqual([saved.input, saved.cache_read, saved.output], [17, 3, 4])
  step('Review a new plan, switch and return, comparing the exact persisted metric')
  await switchStore(hub.page, 'telemetry', 'telemetry', 'alternate-telemetry')
  await switchStore(hub.page, 'telemetry', 'alternate-telemetry', 'telemetry', { overwrite: true })
  assert.deepEqual(ledger(host, 'usage', 'codex'), saved)

  await closeManagement(page)
  step('Record a fresh native quota observation after the queue preview')
  const quota = await panel(page)
  await quota.getByRole('combobox', { name: '采集应用' }).selectOption('agy')
  await rejectStale('sync', 'sync-alt', async () => {
    await button(quota, '同步原生配额并入账').click()
    await review(page)
    await quota.getByRole('status', { name: '本次回执' }).getByText(/本次处理 1 条观测/).waitFor()
  })
  await delivered(host, hub.host, 'quota', 'agy')
  const original = cursors(host, 'sync')
  assert(original.length > 0)
  await switchStore(hub.page, 'sync', 'sync', 'sync-alt')
  assert.deepEqual(cursors(host, 'sync-alt'), original)
  await switchStore(hub.page, 'sync', 'sync-alt', 'sync', { overwrite: true })
  assert.deepEqual(cursors(host, 'sync'), original)
  assert.deepEqual(ledger(host, 'usage', 'codex'), saved)
  checkHistory(host, [host.home, 'private-quota-error', 'synthetic-test-message'])
  assert.deepEqual(errors, [])
  step('Passed fresh usage, quota, stale approval rejection and exact ledger and cursor round trips')
} finally {
  await node?.close()
  await hub?.close()
  await browser.close()
}
