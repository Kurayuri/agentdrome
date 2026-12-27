// W01: exercise the frozen v0.2.1 UI, never a developer's running service.
// Hosts are first-use installations. No pairing, grants or profiles are seeded.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

const root = resolve(process.argv[2] || join(import.meta.dirname, '../../../../target/v03-baseline'))
const { chromium } = createRequire(join(root, 'src/apps/web/package.json'))('playwright')
const release = join(root, 'agentdrome-0.2.1-x86_64-unknown-linux-gnu')
const binary = join(release, 'agentdrome')
const web = join(release, 'web')
assert(existsSync(binary) && existsSync(join(web, 'index.html')), 'Build the R01 baseline first')
const tmp = mkdtempSync(join(tmpdir(), 'agentdrome-w01-'))
const children = new Set()
const errors = []
const observations = {}
let browser
let upstreamRequests = 0
const upstream = createServer((_, res) => {
  upstreamRequests++
  res.writeHead(503).end()
})

async function stop(child) {
  if (child.exitCode !== null || child.signalCode !== null) return
  const done = once(child, 'exit')
  child.kill('SIGTERM')
  const timer = setTimeout(() => child.kill('SIGKILL'), 5000)
  try {
    await done
  } finally {
    clearTimeout(timer)
  }
}

// Fixture actions are limited to installing and restarting the four test processes.
// The temporary login proof stays in memory and is entered in the original form.
async function start(role, name, port = 0) {
  const home = join(tmp, name)
  const state = join(home, 'state')
  const env = {
    PATH: [home, dirname(process.execPath), '/usr/bin', '/bin'].join(':'),
    HOME: home,
    TMPDIR: tmp,
    LANG: 'C.UTF-8',
    AGENTDROME_HOME: state,
    AGENTDROME_CODEX_BIN: join(home, 'codex'),
    AGENTDROME_AGY_BIN: join(home, 'agy'),
    AGENTDROME_CODEX_HOME: join(home, '.codex'),
    AGENTDROME_AGY_HOME: join(home, '.gemini'),
  }
  mkdirSync(env.AGENTDROME_CODEX_HOME, { recursive: true, mode: 0o700 })
  mkdirSync(env.AGENTDROME_AGY_HOME, { recursive: true, mode: 0o700 })
  for (const bin of [env.AGENTDROME_CODEX_BIN, env.AGENTDROME_AGY_BIN])
    writeFileSync(bin, '#!/bin/sh\nexit 1\n', { mode: 0o700 })
  const child = spawn(binary, [
    'serve', '--port', String(port), '--role', role, '--name', name, '--web-dir', web,
  ], { cwd: home, env, stdio: ['ignore', 'ignore', 'inherit'] })
  children.add(child)
  const marker = join(state, 'endpoint.json')
  const deadline = Date.now() + 30000
  while (!existsSync(marker)) {
    assert(child.exitCode === null && Date.now() < deadline, 'Isolated host failed to start')
    await delay(50)
  }
  const endpoint = JSON.parse(readFileSync(marker, 'utf8'))
  return { child, role, name, port: endpoint.port, base: 'http://127.0.0.1:' + endpoint.port, token: endpoint.web }
}

function button(root, name) {
  return root.getByRole('button', { name, exact: true })
}

async function navigate(page, name) {
  await page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
  await page.getByRole('heading', { name, exact: true, level: 1 }).waitFor()
}

async function checkPairing(host) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' })
  page.setDefaultTimeout(10000)
  page.on('pageerror', (error) => errors.push(error.name))
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url())
    if (url.origin !== host.base || url.pathname === '/internal') {
      errors.push('unexpected destination')
      return route.abort()
    }
    return route.continue()
  })
  await page.goto(host.base)
  await page.getByText('连接控制台', { exact: true }).waitFor()
  assert.equal(await page.locator('form input').count(), 1)
  const reply = page.waitForResponse((r) => r.url().endsWith('/api/v1/snapshot'))
  await page.getByLabel('访问令牌').fill(host.token)
  await button(page, '连接 Agentdrome').click()
  const snapshot = await (await reply).json()
  assert.equal(snapshot.host_version, '0.2.1')
  assert.equal(snapshot.node.role, host.role)
  assert.equal(snapshot.nodes.length, 1)
  await navigate(page, '节点管理')
  const list = page.getByRole('region', { name: '节点列表' })
  await list.getByText(/新节点需通过命令行配对/).waitFor()
  const guide = page.locator('details.pairing-guide')
  await guide.locator('summary').click()
  await guide.getByText(/停止两端的 Agentdrome 服务/).waitFor()
  if (host.role === 'standalone') await guide.getByLabel('本机将作为').selectOption('node')
  const side = host.role === 'hub' ? 'hub' : 'node'
  const opposite = side === 'hub' ? 'node' : 'hub'
  await guide.getByText(new RegExp('pair export ' + side + '.public.json')).waitFor()
  await button(guide, '下一步').click()
  await guide.getByText(new RegExp('pair review ' + opposite + '.public.json')).waitFor()
  await button(guide, '下一步').click()
  await guide.getByText(/pair add .*--expect/).waitFor()
  await button(guide, '下一步').click()
  await guide.getByText(/agentdrome serve/).waitFor()
  await button(guide, '回到开头').click()
  assert.equal(await list.getByRole('row').count(), 2) // header plus this one machine
  return page
}

async function checkRemembered(page, host) {
  await navigate(page, '本机设置')
  await page.getByLabel('设备名称').fill('W01 Browser')
  await button(page, '记住此浏览器').click()
  await button(page, '确认执行').click()
  await page.getByText('已记住此浏览器', { exact: true }).waitFor()
  await stop(host.child)
  await start(host.role, host.name, host.port)
  await page.reload()
  await page.getByText('已记住此浏览器', { exact: true }).waitFor()
  await page.getByText(/管理其他设备需用本机临时链接重新登录/).waitFor()
  await button(page, '撤销').click()
  await button(page, '确认执行').click()
  await page.getByText('连接控制台', { exact: true }).waitFor()
}

async function checkOperations(page) {
  const dialog = page.getByRole('dialog')
  const field = (name) => dialog.locator('[name="' + name + '"]')
  const calls = []
  page.on('request', (request) => {
    if (request.method() !== 'POST') return
    const body = request.postDataJSON()
    calls.push(body.capability ?? body.action ?? new URL(request.url()).pathname)
  })
  await button(page, '升级记录 0').click()
  await dialog.getByText('在设备本机维护').click()
  for (const command of ['rollout switch', 'recovery backup', 'recovery verify', 'recovery restore', 'rollout rollback'])
    await dialog.getByText(command, { exact: true }).first().waitFor()
  await button(dialog, '关闭窗口').click()
  observations.W15 = 'service history only, switch/backup/restore/rollback instructions'

  await navigate(page, '插件管理')
  const suite = page.locator('details.suite').filter({ hasText: 'agentdrome suite install codex' })
  await suite.locator('summary').click()
  await suite.getByText('agentdrome suite install codex', { exact: true }).waitFor()
  await page.getByText('agentdrome plugin catalog list INDEX', { exact: true }).waitFor()
  assert.equal(await page.locator('input[type=file]').count(), 0)
  await button(page, '检查插件').click()
  await page.getByText(/已核对 .* 个插件/).waitFor()
  observations.W09 = 'local diagnostics available, suite/catalog CLI, no file input'
  const transfer = page.getByRole('region', { name: '账号库迁移' })
  await transfer.locator('summary').click()
  await transfer.getByText(/plugin install .*accounts-reauth/).waitFor()
  await button(transfer, '复制安装命令').waitFor()
  observations.W12 = 'account replacement starts with a local install command'

  // Record a real, harmless preview. Reload before confirmation. The old audit
  // page has a different correlation ID and cannot reopen this confirmation.
  const plugin = page.getByRole('article').filter({ hasText: 'kicker · v' })
  await button(plugin, '停用').click()
  const previewResponse = page.waitForResponse((r) => r.url().endsWith('/invoke') &&
    r.request().postDataJSON().capability === 'plugin.disable')
  await button(dialog, '预览操作').click()
  await button(dialog, '确认执行').waitFor()
  const preview = await (await previewResponse).json()
  assert.equal(preview.status, 'preview')
  assert(preview.operation_id)
  observations.W03 = 'local temporary login can preview plugin.disable without administrator enrollment'
  await page.reload()
  await button(plugin, '停用').waitFor()
  assert.equal(await dialog.count(), 0)
  const auditResponse = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/v1/audit')
  await navigate(page, '操作记录')
  const audit = await (await auditResponse).json()
  const row = audit.entries.find((entry) => entry.capability === 'plugin.disable')
  assert(row?.status === 'preview' && row.operation && row.operation !== preview.operation_id)
  const entry = page.getByRole('row').filter({ hasText: 'plugin.disable' })
  await entry.waitFor()
  assert.equal(await entry.getByRole('button').count(), 0)
  assert(!calls.includes('/api/v1/confirm'))
  observations.W04 = 'preview lost on reload, different audit ID, plugin still enabled'

  await navigate(page, '账号与供应商')
  const codex = page.locator('.login-list > div').filter({ hasText: 'Codex' })
  await button(codex, '登录指引').click()
  await button(dialog, '查询').click()
  await dialog.getByText('在目标节点的终端执行', { exact: true }).waitFor()
  await dialog.getByText(/codex login/).waitFor()
  await button(dialog, '我已完成，核实登录').waitFor()
  await button(dialog, '关闭窗口').click()
  observations.W06 = 'Codex login command, separate verification button'
  await button(page, '受管实例').click()
  await page.getByText(/复制命令到本机终端启动/).waitFor()
  observations.W07 = 'managed CLI profiles require a terminal'

  // Create only synthetic data through visible forms and confirm through the UI.
  const dummy = 'w01-synthetic-key'
  async function confirm() {
    await button(dialog, '预览操作').click()
    await button(dialog, '确认执行').waitFor()
    assert(!(await dialog.innerText()).includes(dummy))
    await button(dialog, '确认执行').click()
    await dialog.getByText('操作已完成', { exact: true }).waitFor()
    await button(dialog, '关闭窗口').click()
  }
  await button(page, '添加账号').click()
  await field('name').fill('W01 Local')
  await field('app').selectOption('codex')
  await field('kind').selectOption('api_key')
  await field('custody').selectOption('local')
  await field('api_key').fill(dummy)
  await confirm()
  await page.getByText('W01 Local', { exact: true }).first().waitFor()
  await button(page, '添加供应商').click()
  await field('name').fill('W01 Loopback')
  await field('app').selectOption('codex')
  await field('account_id').selectOption({ index: 1 })
  await field('protocol').selectOption('responses')
  await field('model').fill('w01-synthetic-model')
  await field('base_url').fill('http://127.0.0.1:' + upstream.address().port + '/v1')
  await confirm()
  await page.getByText('W01 Loopback', { exact: true }).first().waitFor()
  await button(page, '本机代理').click()
  const panel = page.getByRole('region', { name: 'Codex 本机代理' })
  await panel.getByLabel('Codex 代理供应商').selectOption({ index: 1 })
  await button(panel, '预览启用').click()
  await confirm()
  await panel.getByText('agentdrome launch codex --proxy', { exact: true }).waitFor()
  assert.equal(upstreamRequests, 0)
  observations.W08 = 'local proxy configured through browser, launch requires CLI, zero upstream requests'
  await panel.getByRole('button', { name: /可选处理阶段/ }).click()
  const stages = panel.locator('details').filter({ hasText: '安装与绑定示例' })
  assert.equal(await stages.count(), 3)
  for (const stage of await stages.all()) {
    await stage.locator('summary').click()
    await stage.getByText(/plugin bind gateway.filter/).waitFor()
  }
  observations.W10 = 'all three filter stages link to CLI installation and binding'

  await navigate(page, '会话阅读器')
  await page.getByText('agentdrome reader allow --minutes 15 --apply').waitFor()
  await page.getByText('备份、恢复和续跑原生会话').click()
  await page.getByText(/agentdrome invoke session_migration.list/).waitFor()
  await page.getByText('agentdrome session-resume --help').waitFor()
  assert.equal(calls.filter((name) => name.startsWith('session')).length, 0)
  observations.W11 = 'separate reader grant and native migration/resume instructions'

  await navigate(page, '本机设置')
  const area = page.getByRole('region', { name: '本机模型探测' })
  await area.getByRole('button', { name: /查看 Kicker 与 lmfpd/ }).click()
  await area.getByText('暂无探测记录').waitFor()
  await area.getByText('本机终端操作说明').click()
  for (const kind of ['kicker', 'lmfpd']) {
    await area.getByLabel('查看命令示例').selectOption(kind)
    await area.getByText(new RegExp('agentdrome probes arm ' + kind)).waitFor()
  }
  assert.equal(calls.filter((name) => name === 'probes').length, 1)
  assert(!calls.some((name) => ['kicker.check', 'lmfpd.inspect', 'telemetry.sync', 'quota.query'].includes(name)))
  observations.W13 = 'probe plans readable, arming via CLI only, no scan or probe'
  await page.getByText('Linux 后台服务').click()
  await page.getByText(/agentdrome service install --apply/).waitFor()
  observations.W14 = 'service install/start/enable/status instructions'
}

try {
  upstream.listen(0, '127.0.0.1')
  await once(upstream, 'listening')
  const hosts = []
  for (const [role, name] of [['hub', 'Hub'], ['node', 'Alpha'], ['node', 'Beta'], ['standalone', 'Single']])
    hosts.push(await start(role, name))
  browser = await chromium.launch({ args: ['--no-proxy-server'], headless: true })
  const hub = hosts[0]
  const page = await checkPairing(hub)
  for (const host of hosts.slice(1)) {
    const other = await checkPairing(host)
    if (host.role === 'standalone') await checkRemembered(other, host)
    await other.close()
  }
  observations.W05 = 'hub, two unpaired nodes and standalone: stop both hosts and exchange JSON'
  await checkOperations(page)
  await stop(hub.child)
  await start(hub.role, hub.name, hub.port)
  await page.reload()
  await page.getByText(/令牌无效或已过期/).waitFor()
  await page.getByLabel('访问令牌').waitFor()
  observations.W02 = 'same-address restart invalidates temporary login, remembered device survives and can self-revoke'
  assert.deepEqual(errors, [])
  assert.equal(upstreamRequests, 0)
  assert.equal(Object.keys(observations).length, 14)
  console.log(JSON.stringify({
    host_version: '0.2.1', chromium: browser.version(), upstream_requests: upstreamRequests,
    observations: Object.fromEntries(Object.entries(observations).sort()),
  }, null, 2))
} finally {
  await browser?.close()
  await Promise.all([...children].map(stop))
  upstream.close()
  rmSync(tmp, { recursive: true, force: true })
}
