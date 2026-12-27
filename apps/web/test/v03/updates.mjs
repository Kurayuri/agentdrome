import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, switchTarget } from './pairing-fixture.mjs'
import { consoleHost } from './services-fixture.mjs'
import { buildReleases, grants, journal } from './updates-fixture.mjs'
import { runWave } from './updates-wave.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const hosts = []
let releases
try {
  console.log('W15 · Deploy three independent managers and approve two nodes via WebAuthn')
  releases = await buildReleases()
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  async function host(name, role = 'node') {
    const machine = await consoleHost(context, { name, role, ...releases.settings })
    hosts.push(machine)
    return machine
  }
  const hub = await host('Update hub', 'hub')
  const target = await host('Pilot')
  const other = await host('Expansion')
  const page = hub.page
  await pairConsoles(hub, target, grants)
  await pairConsoles(hub, other, grants)
  const go = async machine => {
    await page.bringToFront()
    if (await management(page).isVisible()) await closeManagement(page)
    if (!await button(page, '切换节点，当前 ' + machine.name).isVisible()) await switchTarget(page, machine.name)
  }
  const evidence = (id, _, observed) => console.log('W15 · ' + id + ' · ' + observed)
  await runWave({ hub, target, other, page, go, evidence }, { disconnect: true })
  for (const machine of hosts) assert.deepEqual(machine.mock.changes, [])
  assert.deepEqual(errors, [])
  console.log('W15 · PASS')
} catch (error) {
  for (const machine of hosts) console.error(machine.name, journal(machine)?.history.map(row => [row.change.type, row.phase]))
  if (hosts.length) console.error('Notices', await management(hosts[0].page).locator('.notice').allInnerTexts().catch(() => []))
  throw error
} finally {
  await Promise.allSettled(hosts.map(item => item.close()))
  await browser.close()
  releases?.close()
}
