// Offline v1 media for the disposable directory. No app database is created
// or modified by the fixture. Restore goes through the normal approval UI.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, review } from './pairing-fixture.mjs'
import { panel } from './refresh-fixture.mjs'

export const archived = 'w16-offline-source'
export const covered = 'w16-daily'
export const epoch = Date.parse('2024-02-28T00:00:00Z') / 1000
export const retryTime = '2025-02-28T09:00:00.000Z'
export const retryId = 'codex_session:thread-v1:w16-retry:1'
export const retryModel = 'w16-retry-test'
export const knownId = 'codex_session:thread-v1:w16-known:1'
export const freeModel = 'w16-recorded-zero'

const path = (host, name) => join(host.state, 'data', 'telemetry', 'backups', name + '.jsonl')
const digest = text => createHash('sha256').update(text).digest('hex')
const line = value => JSON.stringify(value) + '\n'

function entry(node, id, values = {}) {
  return { node, rank: values.end ? 1 : 0, metric: { usage: {
    id, app: 'codex', at: epoch + 1, model: 'w16-detail', provider: '_codex_session',
    input: 17, output: 4, cache_read: 3, cache_write: 0, source: 'codex_session',
    cost_kind: 'unknown', requests: 1, revision: 1, ...values,
  } } }
}

function write(host, name, entries) {
  const key = row => row.node + '\t' + row.metric.usage.id
  entries.sort((a, b) => key(a) < key(b) ? -1 : 1)
  const counts = {
    nodes: new Set(entries.map(row => row.node)).size, details: 0, gateway: 0,
    days: 0, observations: 0, recorded: 0, estimated: 0, unknown: 0, v2: 0,
  }
  for (const { metric: { usage } } of entries) {
    counts[usage.end ? 'days' : 'details']++
    counts[usage.cost_kind]++
  }
  const header = { format: 'agentdrome-ledger-v1', node: 'archive', snapshot: 'a'.repeat(32), records: entries.length }
  const body = line(header) + entries.map(line).join('')
  const sha256 = digest(body)
  mkdirSync(join(host.state, 'data', 'telemetry', 'backups'), { recursive: true, mode: 0o700 })
  writeFileSync(path(host, name), body + line({ counts, sha256 }), { flag: 'wx', mode: 0o600 })
  return sha256
}

export function media(host, node) {
  const rows = [1, 2, 3, 4].map(i => entry(archived, 'record-' + i, {
    at: epoch + i * 60, cache_write: i,
    ...(i < 3 && { cost_kind: 'recorded', cost_usd: '0.004321000000000001' }),
  }))
  rows.push(entry(covered, 'covered-detail'), entry(covered, 'daily', { at: epoch, end: epoch + 86400, source: 'import' }))
  rows.push(entry(node, retryId, { at: Date.parse(retryTime) / 1000, model: retryModel, input: 91 }))
  return {
    valid: write(host, 'w16-media', rows),
    conflict: write(host, 'w16-conflict', [
      entry(archived, 'record-3', { at: epoch + 180, input: 777, cache_write: 3 }),
      entry(archived, 'missing'),
    ]),
  }
}

export function knownMedia(host, node) {
  return write(host, 'w16-known', [
    entry(node, knownId, { at: Date.parse(retryTime) / 1000, model: retryModel, input: 77 }),
    entry(node, 'w16-free', { at: Math.floor(Date.now() / 1000), model: freeModel, cost_kind: 'recorded', cost_usd: '0' }),
  ])
}

export function checkBackup(host, name) {
  const file = readFileSync(path(host, name), 'utf8')
  assert.equal(file.at(-1), '\n')
  const lines = file.trimEnd().split('\n')
  const footer = JSON.parse(lines.pop())
  assert.equal(footer.sha256, digest(lines.join('\n') + '\n'))
  const header = JSON.parse(lines.shift())
  const entries = lines.map(row => JSON.parse(row))
  assert.equal(entries.length, header.records)
  return { header, entries, footer }
}

export async function ledger(page) {
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '账本与投递').click()
  const ui = management(page).getByRole('region', { name: '账本与投递', exact: true })
  await ui.getByText(/^执行节点 /).waitFor()
  return ui
}

export async function pane(ui, name) {
  await button(ui, name).click()
  await ui.getByRole('combobox', { name: '账本应用' }).selectOption('codex')
}

export async function scan(page) {
  const ui = await panel(page)
  await ui.getByRole('combobox', { name: '采集应用' }).selectOption('codex')
  await button(ui, '扫描用量并入账').click()
  await review(page, { expected: ['不查询配额'] })
  await ui.getByText(/本次处理 .* 条 · 冲突/).waitFor()
  await closeManagement(page)
}
