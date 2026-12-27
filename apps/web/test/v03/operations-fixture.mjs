// Linux-only disposable data sources and independent, read-only evidence.
// The browser still drives every management action, including retries by hand.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'

const sentinel = 'private-session-content-for-operations-test'

export function sources({ home }) {
  const timestamp = new Date().toISOString()
  const records = [
    { type: 'session_meta', payload: { id: 'collection-operations' } },
    { type: 'turn_context', payload: { model: 'sample-model' } },
    { type: 'event_msg', payload: { type: 'user_message', message: sentinel } },
    {
      type: 'event_msg',
      payload: {
        type: 'token_count',
        info: { last_token_usage: { input_tokens: 20, cached_input_tokens: 3, output_tokens: 4 } },
      },
    },
  ]
  writeFileSync(join(home, '.codex/sessions/rollout-operations.jsonl'),
    records.map(record => JSON.stringify({ timestamp, ...record }) + '\n').join(''), { mode: 0o600 })
  // Deliberately leave the Codex quota provider unavailable. Only the
  // synthetic Antigravity CLI can return a quota in this home.
  writeFileSync(join(home, 'agy'), `#!/usr/bin/python3
from pathlib import Path
import sys

if sys.argv[1:] == ["help", "usage"]:
    print("usage --json")
elif sys.argv[1:] == ["usage", "--json"]:
    with Path(__file__).with_name("quota-calls").open("a") as stream:
        print("usage", file=stream)
    print('{"groups":[{"name":"Weekly","buckets":[{"id":"wk","remaining_fraction":0.75}]}]}')
else:
    sys.exit(2)
`, { mode: 0o700 })
}

export function calls({ home }) {
  const path = join(home, 'quota-calls')
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n').length : 0
}

function read(path, inspect) {
  const db = new DatabaseSync(path, { readOnly: true, timeout: 2000 })
  try {
    db.exec('BEGIN')
    return inspect(db)
  } finally {
    db.close()
  }
}

export function state(host) {
  return read(join(host.state, 'host.sqlite3'), db => {
    const select = db.prepare('SELECT v FROM kv WHERE k = ?')
    const load = key => JSON.parse(select.get(key)?.v ?? 'null')
    const journal = load('management.operations.v1') ?? []
    const audit = db.prepare('SELECT entry FROM audit ORDER BY seq').all().map(row => JSON.parse(row.entry))
    const jobs = load('collection.jobs.v1')
    const persisted = JSON.stringify({ journal, audit, jobs })
    for (const secret of [sentinel, host.home, 'Test administrator', 'Test authenticator',
      'admin.', 'ad_admin_', 'clientDataJSON', '"ticket"', '"input"', '"review"', '"schedule"']) {
      assert(!persisted.includes(secret), 'Unexpected request data or identity in durable history')
    }
    return {
      schedule: load('collection.schedule.v1'),
      operations: journal.map(entry => entry.record),
      audit,
      jobs: Object.values(jobs?.latest ?? {}),
    }
  })
}

export function operation(host, id, expected, statuses) {
  const { operations, audit } = state(host)
  const row = operations.find(entry => entry.id === id)
  assert(row, 'No durable operation')
  assert.equal(row.state, expected)
  assert(row.updated_at >= row.created_at)
  const matching = audit.filter(entry => entry.operation === id)
  assert(matching.every(entry => entry.capability === row.action))
  if (statuses) assert.deepEqual(matching.map(entry => entry.status), statuses)
  return row
}

export function ledger(host, kind, app) {
  return read(join(host.state, 'data/telemetry/ledger.db'), db => {
    const entries = db.prepare('SELECT body FROM reported WHERE kind = ? AND app = ?').all(kind, app)
    assert.equal(entries.length, 1, kind + ' must have exactly one persisted sample')
    assert(!entries[0].body.includes(sentinel))
    return JSON.parse(entries[0].body).metric[kind]
  })
}

const sessions = new WeakMap()

// Drop a response after the target committed it. Intercept no request bodies
// outside the disposable management endpoint, and never replay the request.
export async function loseReply(page, host, type, action) {
  // Chromium tears down the page's virtual authenticator when an attached
  // debugger detaches. Keep one session until the test closes its page.
  const cdp = sessions.get(page) ?? await page.context().newCDPSession(page)
  sessions.set(page, cdp)
  let dropped = false
  await cdp.send('Fetch.enable', { patterns: [
    { urlPattern: host.origin + '/api/v1/management', requestStage: 'Response' },
  ] })
  const onPaused = async ({ requestId, request, responseStatusCode }) => {
    const discard = !dropped && responseStatusCode === 200 &&
      JSON.parse(request.postData ?? '{}').command?.type === type
    if (discard) dropped = true
    const resume = discard
      ? cdp.send('Fetch.failRequest', { requestId, errorReason: 'ConnectionReset' })
      : cdp.send('Fetch.continueRequest', { requestId })
    await resume.catch(() => { /* Fetch.disable also resumes outstanding reads. */ })
  }
  cdp.on('Fetch.requestPaused', onPaused)
  try {
    await action()
    assert(dropped, 'Expected the browser to lose one ' + type + ' response')
  } finally {
    await cdp.send('Fetch.disable')
    cdp.off('Fetch.requestPaused', onPaused)
  }
}
