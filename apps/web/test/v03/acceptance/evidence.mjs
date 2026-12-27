// Keep the frozen W01 table independent. A failed or partial run always
// reports the missing rows, without copying raw HTTP traffic or test secrets.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join, relative, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'

export const root = resolve(import.meta.dirname, '../../../../..')
export const order = [
  'navigation', 'development', 'plugins', 'filters', 'sessions', 'handoff', 'accounts',
  'operations', 'refresh', 'packages', 'ledger', 'pricing', 'analysis', 'automation', 'updates', 'services', 'disconnect',
]
export const command = 'node apps/web/test/v03/acceptance/index.mjs'
const matrix = 'docs/v0.3/operations.md'

export function inspect(host, file, query, ...parameters) {
  const db = new DatabaseSync(join(host.state, file), { readOnly: true, timeout: 3000 })
  try { return db.prepare(query).all(...parameters) } finally { db.close() }
}

export function state(machine, key) {
  const [row] = inspect(machine.host, 'host.sqlite3', 'SELECT v FROM kv WHERE k = ?', key)
  return row && JSON.parse(row.v)
}

const digest = path => createHash('sha256').update(readFileSync(path)).digest('hex')

// Keep source hashes independent from mutable workspace line numbers.
export function sources() {
  const files = readdirSync(import.meta.dirname).filter(file => file.endsWith('.mjs'))
  const fixtures = readdirSync(join(import.meta.dirname, '..')).filter(file =>
    file.endsWith('-fixture.mjs') && file !== 'native-hub-fixture.mjs')
  const python = ['checks', 'local_alignment', 'native', 'probe_identity', 'probes', 'provider_tools',
    'quota_targets', 'session_migration', 'support', 'v03/probe_fixture']
  const examples = ['usage-brief/build.py', 'usage-brief/ui/brief.html',
    ...['rust-quota', 'usage-brief'].flatMap(id =>
      ['Cargo.toml', 'Cargo.lock', 'src/main.rs', 'manifest.json'].map(file => id + '/' + file)),
    ...['cordis-minimal', 'usage-brief/script'].flatMap(id =>
      ['manifest.json', 'plugin/manifest.json', 'plugin/plugin.mjs', 'plugin/SHA256SUMS'].map(file => id + '/' + file))]
  return [
    ...files, ...fixtures.map(file => '../' + file), '../updates-build.mjs', '../updates-wave.mjs',
    '../packages-media.mjs', '../packages-ui.mjs', ...examples.map(file => '../../../../../examples/' + file),
    '../../navigation-browser.mjs', '../../../../../examples/alternate-telemetry/plugin.py',
    '../../../../../examples/topology-view/plugin.py', '../../../../../scripts/v03/acceptance',
    ...python.map(name => '../../../../../tests/framework/' + name + '.py'),
  ].map(file => relative(root, join(import.meta.dirname, file))).sort()
}

export function sourceDigest(read = file => readFileSync(join(root, file))) {
  const hash = createHash('sha256')
  for (const file of sources()) hash.update(file).update('\0').update(read(file)).update('\0')
  return hash.digest('hex')
}

export function inventory() {
  const rows = new Map()
  const lines = readFileSync(join(root, matrix), 'utf8').split('\n')
  for (const [index, line] of lines.entries()) {
    if (!/^\| [A-Z]\d{2} \|/.test(line)) continue
    const columns = line.split('|').slice(1, -1).map(cell => cell.trim())
    const [id] = columns
    if (columns.length === 7) {
      assert(!rows.has(id))
      rows.set(id, { id, workflow: columns[2], matrix: matrix + '#L' + (index + 1), checks: [] })
    }
  }
  assert.equal(rows.size, 56, 'Review changes to the W01 acceptance matrix')
  return rows
}

// Keep errors attributable to the failing test, without including Playwright's
// snapshots, DOM text, profiles or query parameters in a saved report.
export function location(error) {
  const frames = String(error.stack).match(/apps\/web\/test\/[\w./-]+\.mjs:\d+(?::\d+)?/g) ?? []
  return frames.filter(frame => !frame.includes('evidence.mjs')).slice(0, 4)
}

// Playwright embeds locators, DOM fragments and sometimes input values in
// its action log. Report only a fixed category for the last rejected attempt.
export function clickWait(error) {
  const cause = error?.name === 'TimeoutError' ? error : error?.cause
  if (cause?.name !== 'TimeoutError' || !/^locator\.click: Timeout /.test(cause.message)) return
  const log = cause.message.split('\n')
  for (const line of log.reverse()) {
    if (line.includes('intercepts pointer events')) return 'covered'
    if (line.includes('element was detached')) return 'detached'
    if (line.includes('element is not enabled')) return 'disabled'
    if (line.includes('element is not visible')) return 'hidden'
    if (line.includes('element is not stable')) return 'unstable'
    if (line.includes('element is outside of the viewport')) return 'offscreen'
    if (line.includes('waiting for scheduled navigations')) return 'navigation'
  }
  return cause.message.includes('waiting for ') && !cause.message.includes('locator resolved to ')
    ? 'no-match' : 'unknown'
}

// A failed snapshot or read can remove a control before its next click.
// Keep one category for the 15s action timeout plus a small lead-in. This
// is context only: an unrelated request may have failed at the same time.
export function networkWatch(now = () => performance.now()) {
  let last
  return {
    observe(code) {
      if (!code || code === 'net::ERR_ABORTED') return
      const kind = code === 'net::ERR_NETWORK_CHANGED' ? 'network_changed'
        : code === 'net::ERR_CONNECTION_RESET' ? 'reset'
        : code === 'net::ERR_INTERNET_DISCONNECTED' ? 'disconnected' : 'other'
      last = { kind, at: now() }
    },
    recent() {
      return last && now() - last.at <= 20_000 ? last.kind : undefined
    },
  }
}

export function safe(text) {
  assert(typeof text === 'string' && text.trim().length > 0 && text.length < 1024)
  assert(!/(?:mock-key-|private-fixture|private-instance|TEST-1234|ad_admin_|admin\.[a-z0-9]{12,}|adp-[a-z0-9]{12,}|\/tmp\/|\/home\/|Bearer )/i.test(text), 'Unsafe evidence')
  return text
}

export function report(selection) {
  const directory = join(root, 'target/v03-w16', process.env.AGENTDROME_TEST_PACKAGE_BUILD ? 'release' : '')
  mkdirSync(directory, { recursive: true, mode: 0o700 })
  const output = join(directory, (selection?.join('-') ?? 'acceptance') + '.json')
  const rows = inventory()
  const log = {
    platform: process.platform + '-' + process.arch,
    revision: safe(process.env.AGENTDROME_TEST_REVISION || 'development'),
    command: command + (selection ? ' --only=' + selection.join(',') : ''),
    matrix_sha256: digest(join(root, matrix)),
    checks_sha256: sourceDigest(),
    input: 'Disposable hub, two fresh nodes and one standalone control. Synthetic clients and loopback upstream.',
    started: new Date().toISOString(), path: relative(root, output), steps: [], rows: [...rows.values()],
  }
  function save(result = 'running') {
    log.result = result
    log.missing = [...rows.values()].filter(row => !row.checks.length).map(row => row.id)
    writeFileSync(output, JSON.stringify(log, null, 2) + '\n', { mode: 0o600 })
  }
  return {
    start(name) {
      log.steps.push(name)
      console.log('W16 · ' + name)
      save()
    },
    build(machine, releases) {
      log.host_sha256 = digest(machine.binary)
      log.web_index_sha256 = digest(join(machine.web, 'index.html'))
      if (releases) log.releases = releases.map(({ id, version, sha256 }) => ({ id, version, sha256 }))
    },
    evidence(id, expected, observed, machine) {
      const row = rows.get(id)
      assert(row, 'Unknown W01 evidence ID')
      const source = location(new Error()).find(frame => !frame.includes('acceptance/index.mjs'))
      assert(source, 'Missing source location for ' + id)
      row.checks.push({
        step: log.steps.at(-1), target: safe(machine.name), expected: safe(expected), observed: safe(observed), source,
      })
      console.log('  ' + id + ' · ' + machine.name + ' · ' + observed)
      save()
    },
    finish(error, recentNetwork) {
      log.ended = new Date().toISOString()
      const blocked = clickWait(error)
      if (error) log.failure = {
        step: log.steps.at(-1), type: error.name, source: location(error), clickWait: blocked, recentNetwork,
      }
      if (!error && !selection && log.rows.some(row => !row.checks.length)) {
        save('incomplete')
        throw new Error('Missing W01 evidence for ' + log.missing.join(', '))
      }
      save(error ? 'failed' : selection ? 'partial' : 'complete')
      console.log('W16 · ' + log.result + ' · ' + (rows.size - log.missing.length) + '/56 · ' + log.path)
      return blocked
    },
  }
}
