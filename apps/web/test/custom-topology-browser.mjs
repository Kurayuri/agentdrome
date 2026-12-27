// Run after building the workspace and web console. Every host and browser
// profile here is disposable. No real client, provider or credentials.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'

const web = resolve(import.meta.dirname, '..')
const dist = resolve(process.env.AGENTDROME_TEST_WEB || join(web, 'dist'))
const exe = resolve(process.env.AGENTDROME_TEST_BIN || join(web, '../../target/debug/agentdrome'))
const examples = resolve(process.env.AGENTDROME_TEST_EXAMPLES || join(web, '../../examples'))
const plugin = join(examples, 'topology-view/plugin.py')
const evidence = resolve(web, '../../target/verification')
const root = mkdtempSync(join(tmpdir(), 'agentdrome-topology-'))
const home = join(root, 'hub')
const env = {
  PATH: '/usr/bin:/bin', LANG: 'C.UTF-8', HOME: root, TMPDIR: root,
  AGENTDROME_HOME: home, AGENTDROME_CODEX_HOME: join(root, '.codex'),
  AGENTDROME_AGY_HOME: join(root, '.gemini'), AGENTDROME_CODEX_BIN: join(root, 'unavailable-codex'),
  AGENTDROME_AGY_BIN: join(root, 'unavailable-agy'),
}
const run = (args, state = home, input) => execFileSync(exe, ['--home', state, '--json', ...args], {
  cwd: root, env: { ...env, AGENTDROME_HOME: state }, input, encoding: 'utf8', stdio: 'pipe', timeout: 30000,
}).trim()
const apply = (id, input) => JSON.parse(run(['invoke', id, '--input', '-', '--apply'], home, JSON.stringify(input))).result
let browser
let server
let step = 'create disposable hub and synthetic devices'

try {
  mkdirSync(evidence, { recursive: true })
  const hub = JSON.parse(run(['init', '--role', 'hub', '--name', 'sensitive-hub']))
  const peers = ['one', 'two'].map((id) => {
    const path = join(root, id)
    const peer = JSON.parse(run(['init', '--role', 'node', '--name', 'sensitive-' + id], path))
    const identity = join(root, id + '.json')
    run(['pair', 'export', identity], path)
    run(['pair', 'add', identity])
    return peer.id
  })
  server = spawn(exe, ['--home', home, 'serve', '--port', '0', '--web-dir', dist], {
    env, cwd: root, stdio: 'ignore',
  })
  const timeout = Date.now() + 30_000
  while (!existsSync(join(home, 'endpoint.json'))) {
    assert(server.exitCode === null && Date.now() < timeout, 'Temporary hub failed to start')
    await delay(100)
  }
  const ids = []
  for (const [i, nodes] of [peers, peers.slice(0, 1)].entries()) {
    const account = apply('account.save', { name: 'sensitive-account-' + i, app: 'codex', kind: 'api_key',
      api_key: 'synthetic-only-' + i, custody: 'hub', nodes })
    const provider = apply('provider.save', { name: 'sensitive-provider-' + i, app: 'codex',
      protocol: 'responses', model: 'sensitive-model', account_id: account.id, base_url: 'https://example.invalid' })
    ids.push(account.id, provider.id)
  }
  apply('account.assign', { action: 'grant', ids: [ids[0]], nodes: [peers[1]],
    expires_at: Math.floor(Date.now() / 1000) + 86400 })
  const present = JSON.parse(run(['plugin', 'install', plugin, '--trust']))
  assert.equal(present.enabled, false)
  const link = run(['ui'])
  const origin = new URL(link).origin
  assert.equal(new URL(link).hostname, '127.0.0.1')
  browser = await chromium.launch({ args: ['--no-proxy-server'], headless: true })
  // Playwright's serviceWorkers: 'block' injects a script into every frame.
  // The intentionally opaque sandbox denies that injected access. Instead
  // use a fresh context, reject worker starts and block every other origin.
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1280, height: 880 } })
  const errors = []
  const calls = []
  page.setDefaultTimeout(12000)
  page.context().on('serviceworker', () => errors.push('unexpected service worker'))
  page.on('pageerror', (err) => errors.push(err.stack || err.name))
  page.on('request', (request) => {
    if (request.url() === origin + '/api/v1/invoke') {
      const { capability, expected_plugin } = request.postDataJSON()
      calls.push(capability)
      if (capability === 'account.topology' && expected_plugin !== 'accounts')
        errors.push('Topology read did not pin the account source')
    }
    if (request.frame() !== page.mainFrame()) errors.push('unexpected frame request')
  })
  await page.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort())
  const button = (name) => page.getByRole('button', { name, exact: true })
  const open = button('设备关系图')
  const approve = button('允许本次查看')
  const frame = page.locator('iframe[title="匿名设备关系图"]')
  const capture = async (name) => {
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
    await page.screenshot({ path: join(evidence, 'web-topology-' + name + '.png'), animations: 'disabled' })
  }
  step = 'no candidate without explicit installation and activation'
  await page.goto(link)
  await page.locator('nav a[href="#accounts"]').click()
  await button('授权审计').waitFor()
  assert.equal(await open.count(), 0)
  run(['plugin', 'enable', 'topology-view', '--apply'])
  const layout = JSON.parse(run(['invoke', 'topology.layout'])).result
  assert.deepEqual(layout, {
    version: 1, direction: 'accounts-first', connections: 'curve', palette: 'indigo', order: 'most-assigned',
  })
  await page.reload()
  step = 'consent, scriptless sandbox and anonymous projection'
  await open.click()
  assert.equal(await frame.count(), 0)
  await capture('consent')
  await button('取消').click()
  await open.click()
  await approve.click()
  await frame.contentFrame().getByRole('img').waitFor()
  const html = await frame.getAttribute('srcdoc')
  assert.equal(await frame.getAttribute('sandbox'), '')
  assert.equal(await frame.getAttribute('referrerpolicy'), 'no-referrer')
  assert.equal(await frame.evaluate((el) => el.contentDocument), null)
  assert(html.includes("default-src 'none'") && html.includes('设备 02') && html.includes('供应商 02'))
  assert(!/<(?:a|script|iframe|image|foreignObject|style|form)\b|https?:|javascript:|url\(/iu.test(html))
  for (const value of [hub.id, ...peers, ...ids, root, 'sensitive-', 'synthetic-only-', 'example.invalid'])
    assert(!html.includes(value), 'an identifying field escaped anonymization')
  await page.getByLabel('聚焦设备').selectOption('1')
  await frame.contentFrame().locator('g[opacity="0.28"]').first().waitFor()
  await capture('focus')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.waitForFunction(() => {
    const viewport = document.querySelector('.topology-viewport')
    return viewport && viewport.scrollWidth <= viewport.clientWidth
  })
  await frame.contentFrame().getByRole('img').waitFor()
  await capture('mobile')
  await button('撤销查看并关闭').click()
  assert.equal(await frame.count(), 0)
  await page.setViewportSize({ width: 1280, height: 880 })
  await open.click()
  assert.equal(await frame.count(), 0)
  await approve.click()
  await frame.waitFor()
  assert.deepEqual(errors, [])
  step = 'refresh the existing account assignment and end the authorization'
  apply('account.assign', { action: 'revoke', ids: [ids[0]], nodes: [peers[1]] })
  await frame.waitFor({ state: 'detached', timeout: 42000 })
  await open.click()
  assert.equal(await frame.count(), 0)
  step = 'disable an active layout and remove its entry without a page reload'
  await approve.click()
  await frame.waitFor()
  run(['plugin', 'disable', 'topology-view', '--apply'])
  // A modal hides background controls from accessibility queries. Wait
  // for the iframe itself to disappear before checking the launcher.
  await frame.waitFor({ state: 'detached', timeout: 42000 })
  await button('授权审计').waitFor()
  assert.equal(await open.count(), 0)
  run(['plugin', 'uninstall', 'topology-view', '--apply'])
  assert(calls.includes('account.topology'))
  assert(!calls.includes('topology.layout'))
  assert.deepEqual(errors, [])
  console.log('Passed opt-in topology view, isolation, responsive layout and revocation checks.')
} catch (error) {
  console.error('Failed during ' + step + '\n' + String(error.message)
    .replace(/#token=[^\s"']+/g, '#token=…').replace(/[0-9a-f]{64}/gi, '…').slice(0, 800))
  process.exitCode = 1
} finally {
  await browser?.close()
  if (server?.exitCode === null && !server.signalCode) {
    const stopped = once(server, 'exit')
    server.kill('SIGTERM')
    const timer = setTimeout(() => server.kill('SIGKILL'), 4000)
    await stopped.finally(() => clearTimeout(timer))
  }
  rmSync(root, { recursive: true, force: true })
}
