// M03. Daily operations are all performed in Chromium. The test controller
// only owns synthetic clients, read-only observations and fault injection.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { clickWait, location } from './acceptance/evidence.mjs'
import { pairConsoles, prepareConsole, switchTarget } from './pairing-fixture.mjs'

const suites = ['accounts', 'ledger', 'queue']
const arg = process.argv[2]
const selected = arg?.startsWith('--only=') ? [arg.slice(7)] : suites
assert(process.argv.length === (arg ? 3 : 2) && (!arg || selected.length === 1 && suites.includes(selected[0])),
  'Use --only=accounts, --only=ledger or --only=queue, or omit the option to run all three')

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
try {
  for (const name of selected) {
    const suite = await import('./handoff-m03-' + name + '.mjs')
    const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
    const errors = []
    context.on('weberror', error => errors.push(error.error().name))
    await context.route('**/*', route => {
      if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
      errors.push('Unexpected external browser request')
      return route.abort()
    })
    let hub, target
    try {
      console.log('M03 · ' + name)
      hub = await prepareConsole(context, { role: 'hub', name: 'Transfer hub' })
      target = await prepareConsole(context, { name: 'Transfer target' })
      await pairConsoles(hub, target, ['handoff.read', ...suite.grants])
      if (!suite.local) await switchTarget(hub.page, target.name)
      await suite.run(hub, target)
      assert.deepEqual(errors, [])
      console.log('M03 · ' + name + ' · PASS')
    } finally {
      await Promise.allSettled([target?.close(), hub?.close()])
      await context.close()
    }
  }
} catch (error) {
  // Playwright errors can include form contents and account names.
  console.error('M03 · FAIL', { type: error.name, source: location(error), click: clickWait(error) })
  process.exitCode = 1
} finally {
  await browser.close()
}
