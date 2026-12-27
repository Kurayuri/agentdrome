import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { inspect, state } from './acceptance/evidence.mjs'
import { usageFile } from './acceptance/refresh.mjs'
import { scan } from './ledger-fixture.mjs'
import { registry } from './plugins-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'
import { snapshot } from './handoff-fixture.mjs'

export const sha = bytes => createHash('sha256').update(bytes).digest('hex')
const canonical = (_key, value) => value && typeof value === 'object' && !Array.isArray(value)
  ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]])) : value
export const digest = value => sha(JSON.stringify(value, canonical))

export function operations(machine, family) {
  return state(machine, 'management.operations.v1').map(entry => entry.record)
    .filter(row => row.action === 'handoff.' + family)
}

export function selected(target, from, to) {
  const config = registry(target.host)
  assert(!config.disabled.includes(from) && config.disabled.includes(to), 'Wrong active store')
  assert(!config.bindings.some(binding => binding.plugin === to), 'Inactive store still bound')
}

export async function stale(hub, target, family, to, write) {
  const page = hub.page
  const submit = await snapshot(page, family, to, { overwrite: false })
  const plan = await management(page).locator('details').filter({ hasText: '查看计划摘要及整组能力' })
    .locator('code').textContent()
  assert.match(plan, /^[a-f0-9]{64}$/)
  await submit.click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  const draft = operations(target, family).at(-1)
  assert.equal(draft.state, 'preview')
  await target.page.bringToFront()
  await write()
  await page.bringToFront()
  await review(page, { expected: [to, plan], privateText: target.host.home })
  await management(page).getByText(/操作未完成/).waitFor()
  const rejection = operations(target, family).at(-1)
  assert.equal(rejection.id, draft.id)
  assert.equal(rejection.state, 'failed')
  assert.equal(rejection.error, 'conflict')
  selected(target, family, to)
  console.log('  stale confirmation rejected', family, plan)
}

export async function collect(target, input) {
  usageFile(target.host, 'm03-' + input, new Date().toISOString(), input, 'm03-synthetic')
  await target.page.bringToFront()
  await scan(target.page)
}

export function entries(machine) {
  return inspect(machine.host, 'data/telemetry/ledger.db',
    'SELECT body FROM entries ORDER BY node,kind,app,id').map(row => JSON.parse(row.body))
}

export const pending = machine => inspect(machine.host, 'data/sync/delivery.db',
  'SELECT count(*) AS n FROM outbox').at(0).n
