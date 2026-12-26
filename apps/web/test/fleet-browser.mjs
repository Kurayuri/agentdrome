// A synthetic device log exercises the real local reader, peer projection,
// console and offline cache. No service upgrade is performed.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'

const latestBatch = 'canary-continued-' + '4'.repeat(42)
const digest = 'c'.repeat(64)

export function seedFleetHistory(node) {
  const record = {
    id: randomUUID(),
    node_id: node.id,
    batch: 'canary-1',
    action: 'switch',
    from_version: null,
    to_version: '0.2.0',
    release_sha256: 'a'.repeat(64),
    status: 'applied',
    stage: 'healthy',
    started_at: 1733281080,
    finished_at: 1733281140,
  }
  const rollback = {
    ...record,
    id: randomUUID(),
    batch: latestBatch,
    action: 'rollback',
    from_version: '0.2.0',
    to_version: '0.1.1',
    release_sha256: digest,
    status: 'rolled_back',
    started_at: 1733281200,
    finished_at: 1733281210,
  }
  writeFileSync(join(node.state, 'rollouts.json'), JSON.stringify([record, rollback]), { mode: 0o600, flag: 'wx' })
}

export async function verifyFleetHistory({ page, fleetPeer, modal, capture, verifyMobileTables, offline = false }) {
  await fleetPeer.getByText(offline ? /^上次为常驻服务/ : /^常驻服务/).waitFor()
  await fleetPeer.getByRole('button', { name: '升级记录 2' }).click()
  await modal.getByText(offline ? /仅历史记录/ : /实时观测/).waitFor()
  if (offline) await modal.getByText(/无法确认当前服务/).waitFor()
  const entries = modal.getByRole('list', { name: '分批升级与回退记录' }).getByRole('listitem')
  assert.equal(await entries.count(), 2)
  await entries.first().getByText('已回退').waitFor()
  await entries.first().getByText('批次 ' + latestBatch).click()
  await entries.first().getByText(digest).waitFor()
  await entries.last().getByText('已应用').waitFor()
  assert.equal(await modal.locator('button').count(), 2, 'log should only offer close controls')
  await capture(offline ? 'fleet-offline-rollouts' : 'fleet-rollouts')
  if (!offline) {
    await page.setViewportSize({ width: 360, height: 800 })
    await modal.getByText(digest).scrollIntoViewIfNeeded()
    assert(await modal.locator('.modal-body').evaluate((el) => el.scrollWidth <= el.clientWidth))
    await capture('mobile-fleet-rollouts')
  }
  await modal.getByRole('button', { name: '关闭窗口' }).click()
  if (!offline) {
    await verifyMobileTables()
    await page.setViewportSize({ width: 1366, height: 900 })
  }
}
