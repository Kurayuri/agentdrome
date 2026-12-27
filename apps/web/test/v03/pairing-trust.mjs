// W05 negative enrollment scenarios against real isolated peer listeners.
// Includes an actual three-minute invitation expiry, without altering clocks.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, issueInvitation, management, openPairing, pairConsoles,
  prepareConsole, review,
} from './pairing-fixture.mjs'

function unpaired(machine) {
  const db = new DatabaseSync(join(machine.host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const load = db.prepare('SELECT v FROM kv WHERE k = ?')
    assert.equal(JSON.parse(load.get('paired')?.v ?? '[]').length, 0)
    assert.equal(JSON.parse(load.get('management.delegation.v1')?.v ?? '{}').scopes?.length ?? 0, 0)
  } finally {
    db.close()
  }
}

async function rejectedJoin(node, code, { expired = false } = {}) {
  const { page } = node
  await openPairing(page)
  const panel = management(page)
  await panel.getByLabel('中心邀请码', { exact: true }).fill(code).catch(() => {
    throw new Error('Invitation field unavailable')
  })
  // Observe which step rejected the code, without issuing any test request.
  const request = page.waitForResponse(response => {
    if (response.url() !== node.host.origin + '/api/v1/management') return false
    const command = response.request().postDataJSON().command
    return command.type === 'preview' && command.action === 'pairing.join'
  })
  await button(panel, '核对中心身份').click()
  if ((await request).ok()) {
    assert(!expired, 'Expired invitation produced an approval')
    await review(page, { privateText: code })
  }
  const error = panel.locator('.management-body > [role=alert]')
  await error.waitFor()
  if (expired) await error.filter({ hasText: /过期/ }).waitFor()
  assert(!(await panel.innerText()).includes(code), 'Invitation leaked into enrollment status')
  assert(await page.evaluate(secret => ![...Object.values(localStorage), ...Object.values(sessionStorage)]
    .some(item => item.includes(secret)), code), 'An invite was written to browser storage')
  unpaired(node)
  // If delivery was uncertain, cancel the local request before proceeding.
  await button(panel, '重新核对').click()
  const cancel = button(panel, '取消邀请')
  await cancel.or(panel.getByLabel('中心邀请码', { exact: true })).first().waitFor()
  if (await cancel.isVisible()) {
    await cancel.click()
    await review(page)
    await panel.getByLabel('中心邀请码', { exact: true }).waitFor()
  }
  await closeManagement(page)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  async function machine(name, role = 'node', peerListen) {
    const instance = await prepareConsole(context, { role, name, peerListen })
    machines.push(instance)
    return instance
  }
  const hub = await machine('Hub', 'hub', '127.0.0.1:0')
  const node = await machine('Invited')
  const guest = await machine('Guest')
  console.log('W05 trust · Reject reuse by a different node after enrollment')
  const used = await pairConsoles(hub, node, ['collection.read'])
  await rejectedJoin(guest, used)

  console.log('W05 trust · Bind one invitation to a specific hub certificate')
  const original = await machine('Original hub', 'hub')
  const oldCode = await issueInvitation(original.page)
  await original.host.stop()
  // Simulate an endpoint being reassigned to an unrelated fresh installation.
  const replacement = await machine('Original hub', 'hub', original.peerListen)
  await rejectedJoin(guest, oldCode)
  unpaired(replacement)

  console.log('W05 trust · Wait for a real invitation to expire')
  const code = await issueInvitation(hub.page)
  const panel = management(hub.page)
  await panel.getByLabel('一次性邀请码', { exact: true }).waitFor({ state: 'hidden', timeout: 190_000 })
  await panel.getByText(/历史邀请/).click()
  await panel.getByText('已过期', { exact: true }).waitFor()
  await rejectedJoin(guest, code, { expired: true })
  console.log('W05 trust · PASS')
} finally {
  await Promise.allSettled(machines.map(machine => machine.close()))
  await browser.close()
}
