// Create a real v0.2.1 pairing, upgrade the hub first, then start the
// upgraded node in the same home. Management always uses the visible UI.
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { existsSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { chromium } from 'playwright'
import { inspect } from './acceptance/evidence.mjs'
import { button, createHost } from './identity-fixture.mjs'
import {
  attachConsole, closeManagement, management, openPairing, peerAddress, peerCard, review,
  selectPermission, switchTarget,
} from './pairing-fixture.mjs'

const baseline = resolve(process.argv[2] || join(import.meta.dirname, '../../../../target/v03-baseline'))
const binary = join(baseline, 'agentdrome-0.2.1-x86_64-unknown-linux-gnu/agentdrome')
assert(existsSync(binary), 'First build the R01 Linux x86_64 release')

function isolated({ home, state }) {
  return {
    cwd: home,
    env: {
      HOME: home, AGENTDROME_HOME: state, TMPDIR: join(home, 'tmp'), LANG: 'C.UTF-8',
      PATH: '/usr/bin:/bin', AGENTDROME_CODEX_HOME: join(home, '.codex'),
      AGENTDROME_AGY_HOME: join(home, '.gemini'), AGENTDROME_CODEX_BIN: join(home, 'codex'),
      AGENTDROME_AGY_BIN: join(home, 'agy'),
    },
  }
}

function command(host, ...args) {
  const result = spawnSync(binary, ['--home', host.state, '--json', ...args], {
    ...isolated(host), encoding: 'utf8', timeout: 15_000,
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

async function checkOldNode(page, hub, node) {
  const commands = []
  const observe = request => {
    if (request.url().endsWith('/api/v1/confirm')) commands.push('confirm')
    if (!request.url().endsWith('/api/v1/management')) return
    const { node: target, command } = request.postDataJSON()
    if (target === node.id) commands.push(command.type)
  }
  page.on('request', observe)
  const snapshot = page.waitForResponse(response =>
    response.url().endsWith('/api/v1/snapshot?node=' + encodeURIComponent(node.id)))
  await switchTarget(page, node.name)
  const view = await (await snapshot).json()
  assert.equal(view.host_version, '0.2.1')
  assert(view.node.online && view.node.id === node.id)
  await button(page, '管理中心').click()
  const panel = management(page)
  const warning = panel.getByRole('alert').filter({ hasText: /升级.*0\.3/ })
  await warning.waitFor()
  const sections = panel.locator('.management-links button')
  const count = await sections.count()
  assert(count >= 17, 'Expected every remote management section')
  const controls = panel.locator('.management-body :is(button,input,select,textarea,a[href])')
  for (let i = 0; i < count; i++) {
    await sections.nth(i).click()
    await warning.waitFor()
    assert.equal(await controls.count(), 0)
  }
  const refresh = page.waitForResponse(response => response.url().endsWith('/api/v1/management')
    && response.request().postDataJSON().node === node.id)
  await button(panel, '重新核对').click()
  const reply = await (await refresh).json()
  assert(['not_delegated', 'upgrade_required'].includes(reply.error?.code))
  await warning.waitFor()
  assert.equal(await controls.count(), 0)
  await switchTarget(page, hub.name)
  await verifyPeer(page, node)
  page.off('request', observe)
  assert(commands.length >= 2 && commands.every(type => type === 'discover'))
  const [row] = inspect(node.host, 'host.sqlite3', `SELECT count(*) AS changes FROM kv
    WHERE k IN ('collection.schedule.v1', 'management.delegation.v1', 'console.identity.v1')`)
  assert.equal(row.changes, 0)
  console.log('W05 migration · Live 0.2.1 peer, upgrade notice in ' + count + ' panels, no writes')
}

async function upgradeHubFirst(context, hub, node) {
  await hub.host.start()
  const legacy = spawn(binary, ['--home', node.host.state, 'serve', '--port', '0'],
    { ...isolated(node.host), stdio: 'ignore' })
  await once(legacy, 'spawn')
  try {
    const center = (await attachConsole(context, hub)).page
    await verifyPeer(center, node)
    await management(center).getByText(/^本机管理员 · 0\.3\./).waitFor()
    await checkOldNode(center, hub, node)
    return center
  } finally {
    if (legacy.exitCode === null && legacy.signalCode === null) {
      const exit = once(legacy, 'exit')
      legacy.kill('SIGTERM')
      const timer = setTimeout(() => legacy.kill('SIGKILL'), 7000)
      try { await exit } finally { clearTimeout(timer) }
    }
  }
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

  console.log('W05 migration · Upgrade only the hub and verify a live old peer')
  const center = await upgradeHubFirst(context, hub, node)
  console.log('W05 migration · Upgrade the node in place, verify both pinned identities and no automatic grant')
  await node.host.start()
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
  await management(center).getByText(/^中心委托 · 0\.3\./).waitFor()
  await management(center).getByText('当前只能查看采集计划。').waitFor()
  assert(await management(center).getByRole('checkbox', { name: '读取会话用量' }).isDisabled())
  assert.deepEqual(errors, [])
  console.log('W05 migration · PASS')
} finally {
  await browser.close()
  await Promise.allSettled(hosts.map(host => host.close()))
}
