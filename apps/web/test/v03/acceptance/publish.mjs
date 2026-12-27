// Publish one complete run against the same W01 table and test sources.
// Never combine partial reports or infer a revision after the test ran.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { command, inventory, order, root, safe, sourceDigest, sources } from './evidence.mjs'

const args = new Set(process.argv.slice(2))
assert(args.size === process.argv.length - 2 && [...args].every(arg => ['--check', '--release'].includes(arg)))
const path = args.has('--release') ? 'target/v03-w16/release/acceptance.json' : 'target/v03-w16/acceptance.json'
const output = 'docs/v0.3/acceptance.json'
const report = JSON.parse(readFileSync(join(root, path), 'utf8'))
assert.equal(report.result, 'complete', 'Only a complete W16 run can be published')
assert.equal(report.path, path)
assert.equal(report.command, command)
assert.equal(report.platform, 'linux-x64')
assert.deepEqual(report.steps, ['installation', 'trust', ...order])
assert.deepEqual(report.missing, [])
assert(!report.failure)
assert(/^[a-f0-9]{7,40}$/.test(report.revision), 'Set AGENTDROME_TEST_REVISION before running W16')
assert(Date.parse(report.started) < Date.parse(report.ended))
for (const value of [report.host_sha256, report.web_index_sha256]) assert.match(value, /^[a-f0-9]{64}$/)
assert.deepEqual(report.releases.map(release => release.id), ['base', 'next'])
for (const release of report.releases) {
  assert.match(release.sha256, /^[a-f0-9]{64}$/)
  assert.match(release.version, /^\d+\.\d+\.\d+$/)
}
assert.notEqual(report.releases[0].sha256, report.releases[1].sha256)
assert.notEqual(report.releases[0].version, report.releases[1].version)
const matrix = readFileSync(join(root, 'docs/v0.3/operations.md'))
assert.equal(report.matrix_sha256, createHash('sha256').update(matrix).digest('hex'), 'W01 changed after the run')
assert.equal(report.checks_sha256, sourceDigest(), 'The W16 tests changed after the run')
// This is a publication check only. The browser journey never invokes Git.
const committed = file => execFileSync('git', ['show', report.revision + ':' + file], { cwd: root })
assert(matrix.equals(committed('docs/v0.3/operations.md')), 'W01 does not match the tested revision')
assert.equal(report.checks_sha256, sourceDigest(committed), 'The W16 tests do not match the tested revision')

const rows = inventory()
assert.deepEqual(report.rows.map(row => row.id), [...rows.keys()])
// Multiple checks can share a W01 row. Require every declared observation,
// including negative cases and checks performed by a later step.
const declared = new Map()
for (const file of sources()) {
  for (const [index, line] of readFileSync(join(root, file), 'utf8').split('\n').entries()) {
    const call = line.match(/^\s*(?:ctx\.)?evidence\(['"]([A-F]\d{2})['"],/)
    if (call) declared.set(file + ':' + (index + 1), call[1])
  }
}
let count = 0
for (const { id, workflow, matrix, checks } of report.rows) {
  const current = rows.get(id)
  assert.equal(workflow, current.workflow)
  assert.equal(matrix, current.matrix)
  assert(Array.isArray(checks) && checks.length > 0, 'No checks for ' + id)
  for (const { step, target, expected, observed, source } of checks) {
    assert(report.steps.includes(step))
    assert(/^W16 (Central|Target|Control|Standalone)$/.test(target))
    safe(expected)
    safe(observed)
    const location = source.replace(/:\d+$/, '')
    assert.equal(declared.get(location), id, 'Unknown or duplicate evidence location for ' + id)
    declared.delete(location)
    count++
  }
}
assert.deepEqual([...declared.keys()], [], 'Some evidence checks were skipped')

if (!args.has('--check')) writeFileSync(join(root, output), JSON.stringify(report, null, 2) + '\n')
console.log('W16 · ' + rows.size + ' workflows · ' + count + ' checks · ' + report.revision)
