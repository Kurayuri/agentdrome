// Public test media and read-only observations. All four token counts vary.
// Monetary units are fixed 10^-18 USD, including known zero and unknown cost.
import assert from 'node:assert/strict'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { digest, sha } from './handoff-m03-checks.mjs'

export const alternate = 'alternate-telemetry'
export const path = (host, suffix) => join(host.state, 'data', alternate, 'example-ledger.' + suffix)
export const destination = host => JSON.parse(readFileSync(path(host, 'json'), 'utf8'))
export const traces = host => readFileSync(path(host, 'pages'), 'utf8').trim().split('\n').map(line => JSON.parse(line))

export function media(host) {
  const dir = join(host.state, 'data/telemetry/backups')
  const rows = Array.from({ length: 205 }, (_, i) => ({
    node: 'm03-source', rank: 0, metric: { usage: {
      id: 'metric-' + String(i).padStart(3, '0'), app: 'codex', at: 1709107200 + i * 60,
      model: 'm03-import', provider: '_codex_session', source: 'codex_session', requests: 1,
      input: 100 + i, output: i + 2, cache_read: i + 4, cache_write: 1 + i % 5, revision: i % 7 + 1,
      ...(i % 3 === 0 ? { cost_kind: 'unknown' } :
        { cost_kind: i % 6 === 1 ? 'estimate' : 'recorded', cost_usd: i % 3 === 1 ? '0.004321000000000001' : '0' }),
    } },
  }))
  const header = { format: 'agentdrome-ledger-v1', node: 'archive', snapshot: 'd'.repeat(32), records: rows.length }
  const counts = { nodes: 1, details: rows.length, gateway: 0, days: 0, observations: 0,
    recorded: 102, estimated: 34, unknown: 69, v2: 0 }
  const body = [header, ...rows].map(row => JSON.stringify(row) + '\n').join('')
  const sha256 = sha(body)
  mkdirSync(dir, { recursive: true, mode: 0o700 })
  writeFileSync(join(dir, 'm03-media.jsonl'), body + JSON.stringify({ counts, sha256 }) + '\n',
    { mode: 0o600, flag: 'wx' })
  return { rows, sha256 }
}

export function totals(rows) {
  const sums = { rows: rows.length, input: 0, output: 0, cache_read: 0, cache_write: 0, unknown: 0, zero: 0 }
  const revisions = {}
  const ids = new Set()
  const cost = { recorded: 0n, estimate: 0n }
  for (const { node, metric: { usage: item } } of rows) {
    const key = JSON.stringify([node, item.app, item.id])
    assert(!ids.has(key), 'Duplicate ledger key')
    ids.add(key)
    revisions[key] = item.revision
    for (const field of ['input', 'output', 'cache_read', 'cache_write']) sums[field] += item[field]
    if (item.cost_kind === 'unknown') {
      assert(item.cost_usd == null)
      sums.unknown += item.requests
    } else {
      assert.match(item.cost_usd, /^\d+(?:\.\d{1,18})?$/)
      const [units, fraction = ''] = item.cost_usd.split('.')
      const amount = BigInt(units + fraction.padEnd(18, '0'))
      if (amount === 0n) sums.zero += item.requests
      assert(Object.hasOwn(cost, item.cost_kind))
      cost[item.cost_kind] += amount
    }
  }
  return { ...sums, cost_usd_e18: String(cost.recorded + cost.estimate),
    recorded_usd_e18: String(cost.recorded), estimated_usd_e18: String(cost.estimate), revision_sha256: digest(revisions) }
}

// Wrap the normal disposable Python ledger. The runner does not write to its
// storage. Stop the host with page 1 staged. On the next attempt falsify only
// the second independent readback page, leaving its declared digest intact.
export function specimen() {
  const file = resolve(import.meta.dirname, '../../../../examples/alternate-telemetry/plugin.py')
  const text = readFileSync(file, 'utf8').replace('def execute(location, call, op):', `
def trace(location, op, page, ack=None):
    row = {k: v for k, v in page.items() if k != "rows"}
    row.update(op=op, count=len(page["rows"]), actual=digest(page), ack=ack)
    with location.with_suffix(".pages").open("ab") as log:
        log.write(encode(row) + b"\\n")

def execute(location, call, op):
    mode = location.with_suffix(".attempt")
`).replace('        return export(state, data)', `
        page = export(state, data)
        if page["offset"] == 100 and mode.is_file() and mode.read_text() == "falsify":
            mode.write_text("retry")
            page["rows"][0]["metric"]["usage"]["input"] += 1
        trace(location, "export", page)
        return page
`).replace('        result = restore(state, data["page"])', `
        page = data["page"]
        if page["offset"] == 100 and not mode.exists():
            import time
            parent = os.getppid()
            mode.write_text("blocked")
            for i in range(200):
                if os.getppid() != parent:
                    break
                time.sleep(.05)
            sys.exit(7)
        result = restore(state, page)
        trace(location, "restore", page, result)
        if result["complete"] and mode.read_text() == "blocked":
            mode.write_text("falsify")
`)
  assert(text.includes('trace(location, "export"') && text.includes('trace(location, "restore"') &&
    text.includes('def trace('))
  const buffer = Buffer.from(text)
  return { manifest: { id: alternate, requires: [] }, sha256: sha(buffer),
    file: { name: 'm03-observed-ledger.py', mimeType: 'application/octet-stream', buffer } }
}

// Recompute the exact wire digests independently of the plugin and host. The
// synthetic usage rows contain integer counters and decimal strings only.
export function verifyPages(label, events, rows, { corrupt = false } = {}) {
  assert.equal(events.length, 3, 'Expected three complete transfer pages')
  const { snapshot, schema } = events[0]
  assert.match(snapshot, /^[a-f0-9]{32}$/)
  let previous = ''
  let offset = 0
  const checked = []
  for (const page of events) {
    const batch = rows.slice(offset, offset + 100)
    const expected = digest([schema, snapshot, rows.length, offset, previous, batch])
    assert.deepEqual([page.schema, page.snapshot, page.total, page.offset, page.previous, page.count],
      [schema, snapshot, rows.length, offset, previous, batch.length])
    assert.equal(page.digest, expected)
    const result = { offset, count: batch.length, sha256: expected }
    if (corrupt && offset === 100) {
      const changed = structuredClone(batch)
      changed[0].metric.usage.input += 1
      result.rejected_sha256 = digest([schema, snapshot, rows.length, offset, previous, changed])
      assert.notEqual(result.rejected_sha256, expected)
    }
    assert.equal(page.actual, result.rejected_sha256 ?? expected)
    checked.push(result)
    offset += batch.length
    previous = expected
    assert.equal(page.next, offset === rows.length ? null : [snapshot, offset, expected].join(':'))
    if (page.op === 'restore') assert.deepEqual(page.ack,
      { complete: offset === rows.length, received: offset, total: rows.length, digest: expected })
  }
  assert.equal(offset, rows.length)
  console.log('  ' + label, JSON.stringify(checked))
  return checked
}
