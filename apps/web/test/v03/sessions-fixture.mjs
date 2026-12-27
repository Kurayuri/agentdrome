// Only synthetic native source material and read-only evidence. The Web
// console creates every grant, backup, mapping, credential and instance.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'

export const message = 'fixture-readable-dialogue'
export const answer = 'fixture-private-response'
export const hidden = 'fixture-never-public-tool-output'

export function source(host, native = false) {
  const home = join(host.home, '.codex')
  assert.equal(host.state, join(host.home, 'state'))
  const records = [
    { type: 'session_meta', payload: { id: 'fixture-reader', base_instructions: hidden } },
    { type: 'response_item', payload: { type: 'message', role: 'user', content: message } },
    { type: 'response_item', payload: { type: 'function_call_output', output: hidden } },
    { type: 'response_item', payload: { type: 'message', role: 'assistant', content: answer } },
  ]
  writeFileSync(join(home, 'sessions/rollout-fixture-reader.jsonl'),
    records.map(value => JSON.stringify({ timestamp: 1_780_000_000, ...value }) + '\n').join(''),
    { mode: 0o600 })
  if (!native) return
  // Reuse the existing Python test's simulated source schema and branch
  // semantics. No Agentdrome database or client profile is preconfigured.
  const framework = resolve(import.meta.dirname, '../../../../tests/framework')
  const data = execFileSync('python3', ['-I', '-B', '-c', `
import json, pathlib, sqlite3, sys
sys.path.insert(0, sys.argv[1])
from session_migration import SCHEMA, PARENT, CHILD, ARCHIVED, create_session
home = pathlib.Path(sys.argv[2])
with sqlite3.connect(home / 'state_5.sqlite') as db:
    db.executescript(SCHEMA)
    files = [create_session(home, db, thread, n) for n, thread in enumerate([PARENT, CHILD, ARCHIVED])]
print(json.dumps({'parent':PARENT,'child':CHILD,'path':str(files[0])}))
`, framework, home], {
    cwd: host.home, env: { HOME: host.home, PATH: '/usr/bin:/bin' }, encoding: 'utf8',
  })
  return JSON.parse(data)
}

export async function openSessions(page) {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '会话与迁移').click()
  await management(page).getByRole('region', { name: '会话与迁移', exact: true }).waitFor()
}

export async function permit(page, seconds = 300) {
  const panel = management(page)
  await button(panel, '限时阅读').click()
  await panel.getByRole('combobox', { name: '阅读时长' }).selectOption(String(seconds))
  await button(panel, '申请限时阅读').click()
  await review(page, { expected: ['sessions.read', String(seconds)] })
  await panel.getByRole('searchbox', { name: '检索目标会话' }).waitFor()
}

export async function read(page, scope = 'all') {
  const panel = management(page)
  await panel.getByRole('searchbox', { name: '检索目标会话' }).fill(message)
  await panel.getByRole('combobox', { name: '检索范围' }).selectOption(scope)
  await button(panel, '检索').click()
  await panel.getByRole('button').filter({ hasText: message }).first().click()
  const article = panel.getByRole('article', { name: '会话正文' })
  await article.getByText(answer, { exact: true }).waitFor()
  assert(!(await panel.innerText()).includes(hidden))
  return article
}

export async function cleared(page) {
  const data = await page.evaluate(() => JSON.stringify({
    text: document.body.innerText,
    session: { ...sessionStorage },
    local: { ...localStorage },
    location: location.href,
    fields: [...document.querySelectorAll('input,textarea')].map(field => field.value),
  }))
  for (const text of [message, answer, hidden, 'private-tool-result', 'private-system', 'private-title']) {
    assert(!data.includes(text), 'A private session field remained in page or browser storage')
  }
}

export function inspect(host) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const events = db.prepare('SELECT entry FROM audit').all().map(row => JSON.parse(row.entry))
    const metadata = db.prepare('SELECT k,v FROM kv WHERE k LIKE ?').all('management.%')
    const persisted = JSON.stringify({ metadata, events })
    for (const text of [message, answer, hidden, 'private-tool-result', 'private-system',
      'private-title', '/fixture/source', '"grant_id"', '"bundle"']) {
      assert(!persisted.includes(text), 'Unexpected sensitive field in durable state or audit')
    }
    // W07 stores the approved project descriptor, including the real path,
    // in its local instance registry. W11 records and the audit must not.
    const history = metadata.filter(row => row.k.startsWith('management.sessions.') || row.k.startsWith('management.operations.'))
    assert(!JSON.stringify({ history, events }).includes(host.home), 'A path escaped into migration history')
    return events
  } finally { db.close() }
}

export const index = path => JSON.parse(readFileSync(join(path, 'index.json'), 'utf8'))
