import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync, readlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'
import { action, consoleHost, open } from './services-fixture.mjs'
import {
  approve, buildReleases, journal, openReport, openUpdates, restored, untilUpdate, waitReceipt,
} from './updates-fixture.mjs'

const step = label => console.log('W15 · ' + label)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let releases, local
try {
  step('Pack signed base and candidate releases with a version mismatch and incompatible catalog entry')
  releases = await buildReleases({ faults: true })
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  local = await consoleHost(context, { name: 'Release owner', role: 'standalone', ...releases.settings })
  const { page, host } = local
  step('Reject untrusted catalog and unsupported protocol')
  const file = join(releases.folder, 'catalog-v1.json')
  const original = readFileSync(file)
  writeFileSync(file, Buffer.concat([original, Buffer.from(' ')]))
  const panel = await openUpdates(page)
  await panel.getByText(/无法核验当前版本/).waitFor()
  assert.equal(await button(panel, '创建加密备份').count(), 0)
  writeFileSync(file, original)
  await openReport(page)
  const [base, next, wrong, future] = releases.builds
  const label = '切换到 ' + next.version
  assert(await button(panel, '切换到 ' + future.version).isDisabled())
  assert(await button(panel, label).isEnabled())
  step('Preview and cancel a real package, then approve a signed package that fails admission')
  await button(panel, label).click()
  await review(page, { cancel: true, expected: [base.version, next.version, next.sha256] })
  assert.equal(journal(local), null)
  const changed = join(releases.folder, 'next/fixture-release')
  const marker = readFileSync(changed)
  await button(panel, label).click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  writeFileSync(changed, Buffer.from('edited after preview'))
  await review(page)
  await panel.getByText(/操作未完成/).waitFor()
  assert.equal(journal(local), null, 'A changed package must fail before cold maintenance')
  writeFileSync(changed, marker)
  const rejected = await approve(page, local, '切换到 ' + wrong.version, { phase: 'recovered', expected: [wrong.sha256] })
  assert(rejected.backup, 'Missing verified backup before admission')
  assert.equal(journal(local).active.sha256, base.sha256)
  await restored(local, rejected)
  step('Kill the manager just after durable admission and recover without replay')
  await button(panel, label).click()
  await review(page)
  const operation = await untilUpdate(() => {
    const row = journal(local)?.history[0]
    return row?.phase === 'preparing' && row
  }, 'No durable cold-transition marker')
  await host.stop('SIGKILL')
  await host.start()
  const reverted = await waitReceipt(local, rejected.id, 'recovered')
  assert.equal(operation.id, reverted.id)
  assert.equal(journal(local).active.sha256, base.sha256)
  await restored(local, reverted)
  step('Switch the live executable, verify the original operation ID after login')
  const success = await approve(page, local, label, { expected: [next.sha256] })
  assert(success.backup)
  await restored(local, success)
  assert.equal(journal(local).active.sha256, next.sha256)
  const proc = (await panel.getByRole('region', { name: '实时版本' }).innerText()).match(/业务 PID (\d+)/)[1]
  assert.equal(readlinkSync('/proc/' + proc + '/exe'), join(releases.folder, 'next/agentdrome'))
  step('Exercise fresh backup, integrity verification and detached restore')
  const saved = await approve(page, local, '创建加密备份')
  await restored(local, saved)
  const area = panel.getByRole('region', { name: '创建加密备份 · ' + saved.id })
  const verified = await approve(page, local, '核验备份', { container: area, expected: [saved.id, saved.backup.sha256] })
  await restored(local, verified)
  const isolated = await approve(page, local, '隔离恢复', { container: area, expected: [saved.id] })
  await restored(local, isolated)
  const archive = join(host.home, '.local/share/agentdrome-backups')
  const account = join(archive, readdirSync(archive)[0])
  assert(existsSync(join(account, 'restore-' + isolated.id + '/host.sqlite3')))
  step('Stop the business child, recheck the durable record in maintenance, and keep it stopped after backup')
  await open(page)
  await action(page, local, '停止业务')
  await loginAdmin(page, host)
  await openReport(page)
  await panel.getByText(/当前版本 .*维护模式/).waitFor()
  await panel.getByText('操作 ID · ' + isolated.id, { exact: true }).waitFor()
  assert(await button(panel, '切换到 ' + wrong.version).isDisabled())
  const paused = await approve(page, local, '创建加密备份', { phase: 'completed', expected: ['保持维护模式'] })
  await restored(local, paused)
  await panel.getByText(/当前版本 .*维护模式/).waitFor()
  const stopped = () => JSON.parse(readFileSync(join(host.state, 'supervisor/state.json'), 'utf8')).paused
  async function beginRollback() {
    await button(panel, '回退到 ' + base.version).click()
    await review(page, { expected: [base.sha256, '失败或中断时保持维护模式'] })
    const row = await untilUpdate(() => {
      const first = journal(local)?.history[0]
      return first?.change.type === 'rollback' && first.phase === 'preparing' && first
    }, 'No durable rollback marker')
    assert.equal(stopped(), true, 'Do not persist a start before the candidate is ready')
    return row
  }
  async function checkStopped(previous, attempt) {
    const failed = await waitReceipt(local, previous.id, 'recovered')
    assert.equal(failed.id, attempt.id)
    assert.equal(journal(local).active.sha256, next.sha256)
    assert.equal(stopped(), true)
    await restored(local, failed)
    await panel.getByText(/当前版本 .*维护模式/).waitFor()
    return failed
  }
  step('Keep the business stopped if rollback preparation fails')
  const attempt = await beginRollback()
  const targetMarker = join(releases.folder, 'base/fixture-release')
  const targetContents = readFileSync(targetMarker)
  let failed
  try {
    writeFileSync(targetMarker, Buffer.from('edited after admission'))
    failed = await checkStopped(paused, attempt)
  } finally {
    writeFileSync(targetMarker, targetContents)
  }
  step('Keep the business stopped after an interrupted maintenance rollback')
  const interrupted = await beginRollback()
  await host.stop('SIGKILL')
  await host.start()
  await checkStopped(failed, interrupted)
  step('Rollback from maintenance on the latest dataset, retaining all later receipts')
  const rollback = await approve(page, local, '回退到 ' + base.version, { expected: [base.sha256] })
  await restored(local, rollback)
  assert.equal(stopped(), false)
  assert.equal(journal(local).active.sha256, base.sha256)
  assert.equal(journal(local).previous, null)
  assert.equal(await button(panel, '回退到 ' + next.version).count(), 0)
  await panel.getByText('操作 ID · ' + isolated.id, { exact: true }).waitFor()
  assert.deepEqual(errors, [])
  assert.deepEqual(local.mock.changes, [])
  step('PASS')
} catch (error) {
  if (local) {
    console.error('Visible notices', await management(local.page).locator('.notice').allInnerTexts().catch(() => []))
    console.error('Journal phases', journal(local)?.history.map(row => [row.change.type, row.phase, !!row.backup]))
    console.error('Visible groups', await management(local.page).getByRole('region').evaluateAll(elements =>
      elements.map(e => e.getAttribute('aria-label')?.split(' · ')[0])).catch(() => []))
  }
  throw error
} finally {
  await local?.close()
  await browser.close()
  releases?.close()
}
