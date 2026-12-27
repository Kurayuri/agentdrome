// Linux M01. AGENTDROME_BASELINE_DIR points to the unpacked, pinned R01 archive.
// AGENTDROME_TEST_BIN and AGENTDROME_TEST_WEB select the upgraded installation.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { readFileSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { chromium } from 'playwright'
import { inspect, state } from './acceptance/evidence.mjs'
import { button, createHost, loginAdmin, registerAdmin, virtualAuthenticator } from './identity-fixture.mjs'
import { closeManagement, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { openProviders, upstream } from './providers-fixture.mjs'

const baseline = process.argv[2] === '--baseline' ? process.argv[3] : process.env.AGENTDROME_BASELINE_DIR
assert(baseline && process.env.AGENTDROME_TEST_BIN && process.env.AGENTDROME_TEST_WEB,
  'Supply --baseline DIR or AGENTDROME_BASELINE_DIR, AGENTDROME_TEST_BIN and AGENTDROME_TEST_WEB')
const step = label => console.log('[gateway-upgrade]', label)
const proxy = 'data/proxy/routes.sqlite3'
const version = '0.3.0'

function seed(host, server) {
  const script = resolve(import.meta.dirname, '../../../../tests/framework/v03/gateway_upgrade.py')
  const result = spawnSync('python3', ['-B', script, resolve(baseline)], {
    cwd: host.home, timeout: 120_000, encoding: 'utf8',
    env: { HOME: host.home, PATH: '/usr/bin:/bin', LANG: 'C.UTF-8' },
    input: JSON.stringify({ endpoint: server.endpoint, credential: server.credential }),
  })
  assert.equal(result.status, 0, 'Failed to verify or seed the pinned 0.2.1 release')
  return JSON.parse(result.stdout)
}

function routeBody(host) {
  const rows = inspect(host, proxy, 'SELECT app, body FROM routes')
  assert.equal(rows.length, 1)
  assert.equal(rows[0].app, 'codex')
  return rows[0].body
}

function pins(host, filter) {
  const { installed, bindings, grants } = state({ host }, 'registry')
  assert.equal(installed[filter.id], filter.digest)
  const file = join(host.state, 'installed', filter.digest)
  assert.equal(createHash('sha256').update(readFileSync(file)).digest('hex'), filter.digest)
  const { ino, mtimeNs } = statSync(file, { bigint: true })
  const matches = bindings.filter(binding => binding.app === 'codex' && binding.capability === 'gateway.filter.request')
  assert.equal(matches.length, 1)
  assert.equal(matches[0].plugin, filter.id)
  return { installed, bindings, grants, ino, mtimeNs }
}

function noTraffic(host, server) {
  assert.equal(server.calls.length, 0, 'Unexpected upstream traffic')
  if (inspect(host, proxy, "SELECT name FROM sqlite_master WHERE name = 'attempts'").length) {
    assert.equal(inspect(host, proxy, 'SELECT COUNT(*) AS n FROM attempts')[0].n, 0)
  }
}

function observe(page) {
  const writes = []
  const capture = request => {
    if (new URL(request.url()).pathname !== '/api/v1/management') return
    const { command } = request.postDataJSON()
    if (command.type === 'preview') writes.push([command.action, command.input])
    if (command.type === 'confirm' || command.type === 'cancel') writes.push(command.type)
  }
  page.on('request', capture)
  return () => { page.off('request', capture); return writes }
}

async function preview(page, panel, route, server) {
  await button(panel, '预演重新核准').click()
  const modal = page.getByRole('dialog', { name: '核对管理操作', exact: true })
  await modal.waitFor()
  const text = await modal.innerText()
  const filter = route.filters[0]
  assert(!text.includes(server.credential))
  for (const field of [
    'providers.configure', 'gateway', route.adapter.version, version, route.name, route.model, route.base_url,
    '请求转换', '完整请求原文', filter.id, filter.version, filter.digest, route.generation, '旧代理凭据失效',
  ]) assert(text.includes(field), 'Approval did not disclose the exact saved route and its body permissions')
  assert(await modal.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
  return modal
}

async function check(page, host, hub, original, server, unchanged) {
  const command = ['providers.reapprove', { app: 'codex', instance: 'default', generation: original.generation }]
  const cancelled = observe(page)
  const panel = await openProviders(page, '路由与启动')
  await panel.getByText('代理已暂停，需重新核对 · ' + original.model, { exact: true }).waitFor()
  await panel.getByText('收发正文的协议插件 · gateway · 0.2.1', { exact: true }).waitFor()
  await panel.getByText('正文处理 · 请求转换 · filter-store · 0.2.1', { exact: true }).waitFor()
  unchanged()
  assert(await button(panel, '预演重新核准').isVisible(), 'No way to retain approved filters and review the new gateway')
  step('Cancel on a narrow screen without replacing the route or reinstalling a filter')
  await page.setViewportSize({ width: 360, height: 800 })
  const first = await preview(page, panel, original, server)
  assert(await button(first, '确认执行').isDisabled())
  unchanged()
  await review(page, { cancel: true })
  unchanged()
  assert.deepEqual(cancelled(), [command, 'cancel'])
  await page.setViewportSize({ width: 1440, height: 960 })
  await closeManagement(page)
  step('Keep a remote preview open with application-scoped routing and body permissions')
  await pairConsoles(hub, { page, host, name: 'Gateway migration' },
    ['providers.read:codex', 'providers.configure:codex', 'plugins.content:codex'])
  await switchTarget(hub.page, 'Gateway migration')
  const delegated = observe(hub.page)
  const remote = await openProviders(hub.page, '路由与启动')
  await preview(hub.page, remote, original, server)
  unchanged()
  step('Require fresh local passkey verification, then explicit confirmation')
  await page.bringToFront()
  await button(page, '登录与权限').click()
  await button(page.getByRole('dialog', { name: '登录与权限' }), '退出登录').click()
  await loginAdmin(page)
  const applied = observe(page)
  await openProviders(page, '路由与启动')
  const modal = await preview(page, panel, original, server)
  assert(await button(modal, '确认执行').isDisabled())
  const verify = button(modal, '再次验证')
  await verify.click()
  await verify.waitFor({ state: 'hidden' })
  unchanged()
  await review(page)
  await panel.getByText('代理已就绪 · ' + original.model, { exact: true }).waitFor()
  await panel.getByText('收发正文的协议插件 · gateway · ' + version, { exact: true }).waitFor()
  assert.equal(await button(panel, '预演重新核准').count(), 0)
  assert.deepEqual(applied(), [command, 'confirm'])
  const updated = JSON.parse(routeBody(host))
  assert(updated.generation && updated.generation !== original.generation)
  assert.deepEqual(updated, { ...original, generation: updated.generation, adapter: { ...original.adapter, version } })
  step('A second confirmation of the old generation must not reapply it')
  await hub.page.bringToFront()
  const receipt = hub.page.waitForResponse(response =>
    new URL(response.url()).pathname === '/api/v1/management' &&
    response.request().postDataJSON()?.command?.type === 'confirm')
  await review(hub.page)
  const result = await (await receipt).json()
  assert.equal(result.operation?.state, 'failed')
  assert.equal(result.operation?.error, 'conflict')
  assert.deepEqual(delegated(), [command, 'confirm'])
  await remote.getByText('代理已就绪 · ' + original.model, { exact: true }).waitFor()
  assert.deepEqual(JSON.parse(routeBody(host)), updated)
}

async function exercise(page, host, server) {
  step('Seed the real 0.2.1 route and exact request consent in a new home')
  const original = seed(host, server)
  const filter = original.filters[0]
  const stored = routeBody(host)
  assert.deepEqual(JSON.parse(stored), original)
  const intact = pins(host, filter)
  noTraffic(host, server)
  const unchanged = () => {
    assert.equal(routeBody(host), stored)
    assert.deepEqual(pins(host, filter), intact)
    noTraffic(host, server)
  }
  step('Start 0.3.0 in the same home and verify the paused route')
  await host.start()
  await virtualAuthenticator(page)
  await registerAdmin(page, host)
  const hub = await prepareConsole(page.context(), { role: 'hub', name: 'Gateway hub' })
  try { await check(page, host, hub, original, server, unchanged) } finally { await hub.close() }
  assert.deepEqual(pins(host, filter), intact)
  noTraffic(host, server)
}

const host = await createHost({ name: 'Gateway migration', role: 'node', startImmediately: false })
try {
  const server = await upstream()
  try {
    const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
    try {
      const context = await browser.newContext({ serviceWorkers: 'block' })
      const page = await context.newPage()
      page.setDefaultTimeout(15_000)
      await context.route('**/*', route => new URL(route.request().url()).hostname === 'localhost'
        ? route.continue() : route.abort())
      await exercise(page, host, server)
    } finally { await browser.close() }
    await host.stop()
    noTraffic(host, server)
    step('PASS')
  } finally { await server.close() }
} finally { await host.close() }
