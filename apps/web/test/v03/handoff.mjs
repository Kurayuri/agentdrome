// An enrolled hub and node operate a disposable synthetic account store. The second
// writer changes the snapshot after review. SQLite is used for assertions only.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { addCredential, addProvider, openProviders } from './providers-fixture.mjs'
import { registry } from './plugins-fixture.mjs'
import { accounts, checkHistory, install, pending, reenter, snapshot, switchStore } from './handoff-fixture.mjs'

const step = message => console.log('[handoff] ' + message)
const key = 'synthetic-source-only'
const next = 'synthetic-new-key'
const endpoint = 'http://127.0.0.1:9/v1'
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let host, hub
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  hub = await prepareConsole(context, { role: 'hub', name: 'Account hub' })
  host = await prepareConsole(context, { role: 'node', name: 'Account target' })
  const { host: target, page: other } = host
  const { page } = hub
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  await pairConsoles(hub, host, ['handoff.read', 'handoff.accounts', 'handoff.reauthorize:codex',
    'handoff.pending:codex', 'providers.read', 'providers.credentials', 'providers.catalog'])
  await switchTarget(page, host.name)
  step('Register a synthetic local account and approve only its required dependency')
  await openProviders(page)
  const first = { name: 'First', credential: key, endpoint, model: 'synthetic-model' }
  await addCredential(page, first)
  await addProvider(page, first)
  await install(other, 'accounts-reauth', ['provider.references'])
  await openProviders(other)
  step('Reject a stale confirmation after another administrator write')
  await (await snapshot(page, 'accounts', 'accounts-reauth', { overwrite: false })).click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await other.bringToFront()
  await addCredential(other, { name: 'Second', credential: 'synthetic-second-key', endpoint })
  await page.bringToFront()
  await review(page, { expected: ['accounts-reauth'], privateText: key })
  await management(page).getByText(/操作未完成/).waitFor()
  const before = accounts(target, 'accounts')
  assert.equal(before.length, 2)
  assert(before.every(row => row.has_value && row.status === 'ready'))
  assert(registry(target).disabled.includes('accounts-reauth'))
  step('Cancel and then transfer public records without credentials')
  await switchStore(page, 'accounts', 'accounts', 'accounts-reauth', { cancel: true, privateText: key })
  assert(registry(target).disabled.includes('accounts-reauth'))
  await switchStore(page, 'accounts', 'accounts', 'accounts-reauth', { count: 2, privateText: key })
  assert.deepEqual(accounts(target, 'accounts'), before)
  const paused = accounts(target, 'accounts-reauth')
  assert(paused.every(row => !row.has_value && row.status === 'unavailable'))
  assert.deepEqual(paused.map(row => row.id).sort(), before.map(row => row.id).sort())
  step('Cancel re-entry, then provide a new value for one identity only')
  const restricted = await pending(page, 'Second')
  assert.equal(await restricted.getByLabel('新的 API 密钥').count(), 0)
  await restricted.getByText(/请到目标本机/).waitFor()
  await reenter(page, 'First', next, { cancel: true, endpoint })
  assert.deepEqual(accounts(target, 'accounts-reauth'), paused)
  await reenter(page, 'First', next, { endpoint })
  const current = accounts(target, 'accounts-reauth')
  assert.equal(current.filter(row => row.has_value).length, 1)
  assert.equal(current.find(row => row.name.startsWith('First')).revision, 2)
  step('Reverse by reviewing the current snapshot, not a stale copy')
  await switchStore(page, 'accounts', 'accounts-reauth', 'accounts', { count: 2, privateText: next, overwrite: true })
  assert.deepEqual(accounts(target, 'accounts-reauth'), current)
  const returned = accounts(target, 'accounts')
  assert(returned.every(row => !row.has_value && row.status === 'unavailable'))
  assert.equal(returned.find(row => row.name.startsWith('First')).revision, 2)
  await reenter(other, 'Second', 'synthetic-local-only', { endpoint })
  assert.equal(accounts(target, 'accounts').filter(row => row.has_value).length, 1)
  for (const node of [target, hub.host]) checkHistory(node, [key, next, 'synthetic-second-key', 'synthetic-local-only', 'First 凭据'])
  assert.deepEqual(errors, [])
  step('Passed stale approval, cancellation, readback, individual re-entry and reverse transfer')
} finally {
  await host?.close()
  await hub?.close()
  await browser.close()
}
