// The shipped implementations and the sample ledger are selected as files
// through Chromium. The only simulated client is installed inside the test home.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { bindLogin, installLogins } from './login-fixture.mjs'
import { createInstance, instance, instanceClient, openInstances } from './instances-fixture.mjs'
import { addCredential, addProvider, openProviders } from './providers-fixture.mjs'
import { mutate, open } from './plugins-fixture.mjs'
import { checkHistory, install, snapshot, switchStore, transferDefinition } from './handoff-fixture.mjs'

const step = message => console.log('[handoff-stores] ' + message)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let machine
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Store transfer' })
  const { page, host } = machine
  const errors = []
  page.on('pageerror', error => errors.push(error.name))
  step('Review and switch pricing in both directions')
  await open(page, '已登记插件')
  const pricing = management(page).getByRole('article', { name: '插件 pricing', exact: true })
  await button(pricing, '停用插件').click()
  await review(page, { expected: ['pricing'] })
  await switchStore(page, 'pricing', 'litellm', 'pricing')
  await switchStore(page, 'pricing', 'pricing', 'litellm')
  step('Switch the ledger to a reviewed external implementation then restore its original owner')
  await install(page, 'alternate-telemetry')
  await switchStore(page, 'telemetry', 'telemetry', 'alternate-telemetry')
  await switchStore(page, 'telemetry', 'alternate-telemetry', 'telemetry')
  step('Restore queue routing after moving the entire queue')
  await install(page, 'sync-alt', ['telemetry.compare', 'telemetry.ingest', 'quota.collect', 'quota.query'])
  await switchStore(page, 'sync', 'sync', 'sync-alt')
  await switchStore(page, 'sync', 'sync-alt', 'sync')
  step('Move all protected instances, preserving client identity and the original native owner')
  installLogins(host, { codexFallback: instanceClient })
  await bindLogin(page, host, 'Synthetic login')
  await createInstance(page, 'Preserved workspace')
  await transferDefinition(page, host, 'Synthetic login', 1)
  await openInstances(page)
  await instance(page, 'Preserved workspace').waitFor()
  step('Require each supplier dependency before moving a nonempty directory')
  const details = { name: 'Directory', model: 'internal-example', credential: 'private-supplier-key', endpoint: 'http://127.0.0.1:9/v1' }
  await openProviders(page)
  await addCredential(page, details)
  await addProvider(page, details)
  const candidate = await install(page, 'providers-alt')
  await snapshot(page, 'providers', 'providers-alt', { blocked: true })
  await open(page, '已登记插件')
  for (const grant of ['account.import', 'account.resolve']) await mutate(page, candidate, '核准 ' + grant)
  await switchStore(page, 'providers', 'providers', 'providers-alt', { privateText: details.credential })
  await switchStore(page, 'providers', 'providers-alt', 'providers', { overwrite: true })
  await openProviders(page)
  await management(page).getByRole('article', { name: details.name, exact: true }).waitFor()
  checkHistory(host, [details.credential, 'private-fixture-token'])
  assert.deepEqual(errors, [])
  step('Passed forward and reverse browser transfers for all five non-vault stores')
} finally {
  await machine?.close()
  await browser.close()
}
