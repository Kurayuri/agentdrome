import assert from 'node:assert/strict'
import { accounts, checkHistory, install, pending, reenter, switchStore } from './handoff-fixture.mjs'
import { addCredential, addProvider, openProviders } from './providers-fixture.mjs'
import { digest, selected, stale } from './handoff-m03-checks.mjs'

export const grants = ['handoff.accounts', 'handoff.pending:codex', 'handoff.reauthorize:codex',
  'providers.read', 'providers.credentials', 'providers.catalog']
const alternate = 'accounts-reauth'
const endpoint = 'http://127.0.0.1:9/v1'

export async function run(hub, target) {
  const { page, host } = target
  const secrets = []
  const credential = index => {
    const value = 'private-m03-fixture-' + index
    secrets.push(value)
    return value
  }
  const read = owner => accounts(host, owner).sort((a, b) => a.name.localeCompare(b.name))
  function check(owner, before, revisions, ready) {
    const rows = read(owner)
    assert.equal(rows.length, revisions.length)
    assert.equal(new Set(rows.map(row => row.id)).size, rows.length)
    assert.equal(digest(rows.slice(0, before.length).map(r => r.id)), digest(before.map(r => r.id)))
    assert.deepEqual(rows.map(row => row.revision), revisions)
    assert.deepEqual(rows.map(row => row.has_value), ready)
    assert(rows.every(row => row.status === (row.has_value ? 'ready' : 'unavailable')))
    return rows
  }
  await install(page, alternate, ['provider.references'])
  const initial = { name: 'Vault1', endpoint, credential: credential(1), model: 'm03-test' }
  await openProviders(hub.page)
  await addCredential(hub.page, initial)
  await addProvider(hub.page, initial)
  await stale(hub, target, 'accounts', alternate, async () => {
    await openProviders(page)
    await addCredential(page, { name: 'Vault2', credential: credential(2), endpoint })
  })
  const original = check('accounts', [], [1, 1], [1, 1])
  await switchStore(hub.page, 'accounts', 'accounts', alternate, { count: 2, displaced: 0, privateText: secrets[0] })
  selected(target, alternate, 'accounts')
  check(alternate, original, [1, 1], [0, 0])
  const restricted = await pending(hub.page, 'Vault2')
  await restricted.getByText(/请到目标本机/).waitFor()
  assert.equal(await restricted.getByLabel('新的 API 密钥').count(), 0)
  await reenter(hub.page, 'Vault1', credential(11), { endpoint })
  check(alternate, original, [2, 1], [1, 0])
  await reenter(page, 'Vault2', credential(21))
  const current = check(alternate, original, [2, 2], [1, 1])
  assert.equal(digest(read('accounts')), digest(original))
  await switchStore(hub.page, 'accounts', alternate, 'accounts', { count: 2, displaced: 2, overwrite: true })
  selected(target, 'accounts', alternate)
  assert.equal(digest(read(alternate)), digest(current))
  check('accounts', current, [2, 2], [0, 0])
  await reenter(hub.page, 'Vault1', credential(12), { endpoint })
  const final = check('accounts', current, [3, 2], [1, 0])
  for (const machine of [hub, target]) checkHistory(machine.host, [...secrets, 'Vault1 凭据'])
  console.log('  revisions', JSON.stringify({ original: original.map(row => row.revision),
    replacement: current.map(row => row.revision), returned: final.map(row => row.revision) }))
}
