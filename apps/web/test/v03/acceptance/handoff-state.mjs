// Independent read-only observations of the synthetic W16 stores. Keep row
// values and database paths out of the published acceptance evidence.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { inspect } from './evidence.mjs'
import { button } from '../identity-fixture.mjs'
import { review } from '../pairing-fixture.mjs'
import { click, field, open, panel } from '../pricing-fixture.mjs'

const json = path => JSON.parse(readFileSync(path, 'utf8'))
const byKey = (_key, value) => value && typeof value === 'object' && !Array.isArray(value)
  ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]])) : value

function fingerprint(rows) {
  const data = rows.map(row => JSON.stringify(row, byKey)).sort()
  return { count: data.length, digest: createHash('sha256').update(JSON.stringify(data)).digest('hex') }
}

function tables(host, owner, database, names) {
  const path = join('data', owner, database)
  if (!existsSync(join(host.state, path))) return []
  const read = sql => inspect(host, path, sql)
  const available = read("SELECT name FROM sqlite_schema WHERE type='table'").map(row => row.name)
  return names.filter(name => available.includes(name)).flatMap(name => {
    const query = name === 'sqlite_sequence' ? 'SELECT name,seq FROM sqlite_sequence WHERE seq>0' :
      name === 'accounts' ? 'SELECT public FROM accounts' : 'SELECT * FROM ' + name
    return read(query).map(row => [database, name, row])
  })
}

export function observe(host, owner) {
  switch (owner) {
    case 'providers':
    case 'providers-alt':
      return fingerprint(tables(host, owner, 'providers.sqlite3', ['providers', 'retired', 'history']))
    case 'accounts':
    case 'accounts-reauth':
      return fingerprint(tables(host, owner, 'accounts.sqlite3', ['accounts', 'retired', 'assignments']))
    case 'telemetry':
      return fingerprint(tables(host, owner, 'ledger.db', ['entries']).map(([, , row]) => JSON.parse(row.body)))
    case 'alternate-telemetry':
      return fingerprint(json(join(host.state, 'data', owner, 'example-ledger.json')).rows)
    case 'sync':
    case 'sync-alt':
      return fingerprint([
        ...tables(host, owner, 'delivery.db', ['lanes', 'usage_progress', 'checkpoints', 'scan_progress',
          'delivery_issues', 'quota_backoff', 'outbox', 'quarantine', 'sqlite_sequence']),
        ...tables(host, owner, 'gateway.db', ['inbox', 'blocked_v2', 'sqlite_sequence']),
      ])
    default: throw new Error('Unknown fixture store')
  }
}

function rates(host, owner) {
  const dir = join(host.state, 'data', owner)
  const pointer = join(dir, 'pricing-generation.json')
  const generation = existsSync(pointer) ? json(pointer) : ''
  assert(!generation || /^book-[a-zA-Z0-9]+$/.test(generation))
  const file = join(dir, generation, 'rates.json')
  return existsSync(file) ? json(file) : {}
}

export async function priceBook(page, host, transfer) {
  const original = () => rates(host, 'litellm')
  const alternate = () => rates(host, 'pricing')
  const initial = original()
  assert.deepEqual(initial, {})
  const row = model => panel(page).getByRole('row').filter({ hasText: model })
  async function add(owner, model, input) {
    await open(page)
    await field(page, '费率模型').fill(model)
    await field(page, '未缓存输入单价').fill(input)
    await field(page, '输出单价').fill('7')
    await click(page, '预演保存费率')
    await review(page, { expected: [owner, model, 'pricing.edit'] })
    await row(model).waitFor()
  }
  const first = 'c10-before-handoff'
  const second = 'c10-during-handoff'
  await add('litellm', first, '1')
  const before = { [first]: { input: '1', output: '7' } }
  assert.deepEqual(original(), before)
  await transfer('pricing', 'litellm', 'pricing', 1, 0)
  assert.deepEqual(alternate(), before)
  await add('pricing', second, '3')
  const after = { ...before, [second]: { input: '3', output: '7' } }
  assert.deepEqual(alternate(), after)
  assert.deepEqual(original(), before)
  await transfer('pricing', 'pricing', 'litellm', 2, 1)
  assert.deepEqual(original(), after)
  assert.deepEqual(alternate(), after)
  await open(page)
  for (const model of [first, second]) {
    await button(row(model), '取消覆盖').click()
    await review(page, { expected: [model, 'litellm'] })
    await row(model).waitFor({ state: 'hidden' })
  }
  assert.deepEqual(original(), initial)
}
