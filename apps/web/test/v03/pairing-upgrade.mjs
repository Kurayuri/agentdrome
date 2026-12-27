// Separate upgrade regression. Use the frozen v0.2.1 release only to create
// a genuinely old offline pairing. The upgraded consoles are Web-only.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { chromium } from 'playwright'
import { button, createHost } from './identity-fixture.mjs'
import {
  attachConsole, closeManagement, management, openPairing, peerAddress, peerCard, review,
  selectPermission, switchTarget,
} from './pairing-fixture.mjs'

const baseline = resolve(process.argv[2] || join(import.meta.dirname, '../../../../target/v03-baseline'))
const binary = join(baseline, 'agentdrome-0.2.1-x86_64-unknown-linux-gnu/agentdrome')
assert(existsSync(binary), 'First build the R01 Linux x86_64 release')

function command({ home, state }, ...args) {
  const result = spawnSync(binary, ['--home', state, '--json', ...args], {
    cwd: home,
    env: {
      HOME: home, AGENTDROME_HOME: state, TMPDIR: join(home, 'tmp'), LANG: 'C.UTF-8',
      PATH: '/usr/bin:/bin', AGENTDROME_CODEX_HOME: join(home, '.codex'),
      AGENTDROME_AGY_HOME: join(home, '.gemini'), AGENTDROME_CODEX_BIN: join(home, 'codex'),
      AGENTDROME_AGY_BIN: join(home, 'agy'),
    },
    encoding: 'utf8', timeout: 15_000,
  })
  assert.equal(result.status, 0, 'Old release failed to run ' + args.slice(0, 2).join(' '))
  return JSON.parse(result.stdout)
}

function initialize(host, role, name) {
  command(host, 'init', '--role', role, '--name', name)
  const file = join(host.home, role + '.public.json')
  return { host, name, ...command(host, 'pair', 'export', file), file }
}

function trust(local, target, endpoint) {
  const args = [target.file, '--fingerprint', target.fingerprint, ...(endpoint ? ['--endpoint', endpoint] : [])]
  const review = command(local.host, 'pair', 'review', ...args)
  assert.equal(review.peer.id, target.id)
  assert.equal(review.local.id, local.id)
  const added = command(local.host, 'pair', 'add', ...args, '--expect', review.plan_sha256)
  assert.deepEqual(added.peers, [target.id])
}

async function verifyPeer(page, peer) {
  await openPairing(page)
  const card = peerCard(page, peer.name)
  await card.getByText('在线', { exact: true }).waitFor()
  await card.getByText(peer.id, { exact: true }).waitFor()
  assert.equal(await card.locator('code').innerText(), peer.fingerprint)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const hosts = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const peerListen = await peerAddress()
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  console.log('W05 migration · Initialize and pair two isolated homes using the R01 release')
  for (const [role, name] of [['hub', 'Legacy hub'], ['node', 'Legacy node']]) {
    hosts.push(await createHost({
      role, name, peerListen: role === 'hub' ? peerListen : undefined, startImmediately: false,
    }))
  }
  const hub = initialize(hosts[0], 'hub', 'Legacy hub')
  const node = initialize(hosts[1], 'node', 'Legacy node')
  trust(hub, node)
  trust(node, hub, 'wss://' + peerListen)

  console.log('W05 migration · Upgrade in place, verify both pinned identities and no automatic grant')
  for (const host of hosts) await host.start()
  const center = (await attachConsole(context, hub)).page
  const local = (await attachConsole(context, node)).page
  await verifyPeer(center, node)
  await verifyPeer(local, hub)
  await management(local).getByText('未授予管理权限', { exact: true }).waitFor()
  await switchTarget(center, node.name)
  await button(center, '管理中心').click()
  await management(center).getByRole('alert').filter({ hasText: /未授予管理权限/ }).waitFor()
  await closeManagement(center)

  console.log('W05 migration · Explicitly delegate read-only access in the node console')
  await local.bringToFront()
  await selectPermission(local, 'collection.read')
  await button(management(local), '预览委托变更').click()
  await review(local, { expected: ['collection.read'] })
  await center.bringToFront()
  await button(center, '管理中心').click()
  await button(management(center), '采集计划').click()
  await management(center).getByText('当前只能查看采集计划。').waitFor()
  assert(await management(center).getByRole('checkbox', { name: '读取会话用量' }).isDisabled())
  assert.deepEqual(errors, [])
  console.log('W05 migration · PASS')
} finally {
  await browser.close()
  await Promise.allSettled(hosts.map(host => host.close()))
}
