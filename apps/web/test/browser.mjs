// Real Agentdrome and Chromium, disposable homes, synthetic native executables.
// No service, database, login state or agent from the user's environment is used.
import assert from 'node:assert/strict'
import { execFile, execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { createServer as httpServer } from 'node:http'
import { promisify } from 'node:util'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'
import { verifyProjects } from './projects-browser.mjs'
import { verifyNavigation, verifyNodeLayouts } from './navigation-browser.mjs'
import { verifyCollectorBinding, verifyExtraUsage, verifySingleUsage } from './extra-usage-browser.mjs'
import { verifyLocal } from './local-browser.mjs'
import { verifyNodeLedger, verifyProxy } from './proxy-browser.mjs'
import { installFilters } from './filter-browser.mjs'
import { verifyQuota } from './quota-browser.mjs'
import { verifyLocalLogin } from './login-review-browser.mjs'
import { verifyCallers } from './callers-browser.mjs'
import { verifyAccountTransfer } from './account-transfer-browser.mjs'
import { verifyAnalysis } from './analysis-browser.mjs'
import { verifySimulation } from './simulation-browser.mjs'
import { verifyMaintenance } from './maintenance-browser.mjs'
import { seedFleetHistory, verifyFleetHistory } from './fleet-browser.mjs'
import { verifyReader } from './reader/browser.mjs'
import { verifyDelegation } from './delegation-browser.mjs'

const web = resolve(import.meta.dirname, '..')
const target = resolve(web, '../../target')
const exe = process.env.AGENTDROME_TEST_BIN || join(target, 'debug/agentdrome')
const dist = process.env.AGENTDROME_TEST_WEB || join(web, 'dist')
const evidence = join(target, 'verification')
assert(existsSync(exe) && existsSync(join(dist, 'index.html')), 'Build the Rust workspace and apps/web first')
const temp = mkdtempSync(join(tmpdir(), 'agentdrome-web-test-'))
const errors = []
const children = []
let browser
let upstream
let stage = 'boot'

function checkpoint(label) {
  stage = label
  console.log('• ' + label)
}
async function waitFor(test, message) {
  const end = Date.now() + 15_000
  do {
    if (await test()) return
    await delay(200)
  } while (Date.now() < end)
  throw new Error(message)
}
function host(role, name, folder = role) {
  const home = join(temp, folder)
  const state = join(home, 'state')
  const codex = join(home, 'codex')
  const agy = join(home, 'agy')
  const sessions = join(home, '.codex', 'sessions')
  mkdirSync(sessions, { recursive: true, mode: 0o700 })
  mkdirSync(join(home, '.gemini'), { mode: 0o700 })
  writeFileSync(
    codex,
    '#!/bin/sh\n[ "$*" = "app-server daemon version" ] || exit 2\necho \'{"status":"stopped","appServerVersion":"0.118.0"}\'\n',
    { mode: 0o700 },
  )
  writeFileSync(agy, readFileSync(join(web, 'test/fixtures/agent.cjs')), { mode: 0o700 })
  const env = {
    PATH: [home, dirname(process.execPath), '/usr/bin', '/bin'].join(':'),
    HOME: home,
    TMPDIR: temp,
    LANG: 'C.UTF-8',
    AGENTDROME_HOME: state,
    AGENTDROME_CODEX_BIN: codex,
    AGENTDROME_AGY_BIN: agy,
    AGENTDROME_CODEX_HOME: join(home, '.codex'),
    AGENTDROME_AGY_HOME: join(home, '.gemini'),
  }
  const run = (args, input) =>
    execFileSync(exe, ['--home', state, '--json', ...args], {
      cwd: home,
      env,
      stdio: 'pipe',
      input,
      encoding: 'utf8',
      timeout: 20_000,
    }).trim()
  const command = (...args) => run(args)
  const json = (...args) => JSON.parse(command(...args))
  const apply = (id, input) => JSON.parse(run(['invoke', id, '--input', '-', '--apply'], JSON.stringify(input))).result
  const id = json('init', '--role', role, '--name', name).id
  const identity = join(home, 'identity.json')
  json('pair', 'export', identity)
  async function serve(...extra) {
    const ports = extra.includes('--port') ? [] : ['--port', '0']
    const proc = spawn(exe, ['--home', state, 'serve', ...ports, '--web-dir', dist, ...extra], {
      env,
      cwd: home,
      stdio: ['ignore', 'ignore', 'pipe'],
    })
    children.push(proc)
    let log = ''
    proc.stderr.setEncoding('utf8').on('data', (text) => {
      log += text
    })
    await waitFor(() => {
      if (proc.exitCode !== null) throw new Error('Test server failed: ' + log.slice(-300))
      return existsSync(join(state, 'endpoint.json'))
    }, 'Test server never became ready')
    return proc
  }
  async function sendSample(local = false) {
    const args = local ? ['proxy', 'exec', 'agy', '--', agy] : ['launch', 'agy', '--']
    await promisify(execFile)(exe, ['--home', state, ...args, 'fixture-sample'], {
      env,
      cwd: home,
      timeout: 15_000,
    })
  }
  return { id, name, state, command, json, apply, identity, sessions, serve, sendSample }
}
async function stop(child) {
  if (child.exitCode !== null || child.signalCode !== null) return
  const exit = once(child, 'exit')
  child.kill('SIGTERM')
  const timer = setTimeout(() => child.kill('SIGKILL'), 3000)
  try {
    await exit
  } finally {
    clearTimeout(timer)
  }
}
async function port() {
  const listener = createServer()
  listener.listen(0, '127.0.0.1')
  await once(listener, 'listening')
  const value = listener.address().port
  await new Promise((resolve) => listener.close(resolve))
  return value
}

async function verify() {
  mkdirSync(evidence, { recursive: true })
  checkpoint('Pair isolated loopback hosts')
  const hub = host('hub', 'Studio')
  const node = host('node', 'Worker')
  const peer = '127.0.0.1:' + (await port())
  hub.json('pair', 'add', node.identity)
  node.json('pair', 'add', hub.identity, '--endpoint', 'wss://' + peer)
  const demo = join(temp, 'demo')
  writeFileSync(demo, readFileSync(join(web, 'test/fixtures/demo-plugin.cjs')), { mode: 0o700 })
  hub.json('plugin', 'install', demo, '--trust')
  // A local optional selector must leave both existing default bindings untouched.
  const weighted = join(dirname(exe), 'agentdrome-routing-weighted')
  const hasWeighted = existsSync(weighted)
  if (hasWeighted) {
    hub.json('plugin', 'install', weighted, '--trust')
    hub.json('plugin', 'enable', 'routing-weighted', '--apply')
  }
  const hasFilters = installFilters(hub, dirname(exe))
  seedFleetHistory(node)
  const center = await hub.serve('--peer-listen', peer)
  const edge = await node.serve()
  const online = () => hub.json('nodes').some((n) => n.id === node.id && n.online)
  await waitFor(online, 'Peer did not connect')
  const link = hub.command('ui')
  const base = new URL(link).origin
  assert(new URL(link).hostname === '127.0.0.1')
  browser = await chromium.launch({ args: ['--no-proxy-server'], headless: true })
  const context = await browser.newContext({
    viewport: { width: 1366, height: 900 },
    locale: 'zh-CN',
    serviceWorkers: 'block',
  })
  const page = await context.newPage()
  page.setDefaultTimeout(6000)
  await context.route('**/*', (route) =>
    new URL(route.request().url()).origin === base ? route.continue() : route.abort(),
  )
  page.on('pageerror', (err) => errors.push(err.name))
  const button = (name, root = page) => root.getByRole('button', { name, exact: true })
  const modal = page.getByRole('dialog')
  const field = (name) => modal.locator('[name="' + name + '"]')
  const nav = async (name) => {
    await page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
    await page
      .getByRole('heading', { level: 1, name: name === '概览' ? '运行概览' : name, exact: true })
      .waitFor()
  }
  const capture = async (name) => {
    await page.evaluate(() => document.fonts.ready)
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'layout overflow')
    await page.screenshot({
      path: join(evidence, 'web-' + name + '.png'),
      fullPage: !(await modal.count()),
      animations: 'disabled',
    })
  }
  const verifyMobileTables = async () => {
    const tables = await page.locator('.table-scroll').evaluateAll((containers) => {
      return containers.map((el) => {
        if (el.classList.contains('table-reflow')) {
          const headings = [...el.querySelectorAll('th')].map((th) => th.textContent)
          const cells = [...el.querySelectorAll('td')]
          return {
            reflow: true,
            fits:
              el.scrollWidth <= el.clientWidth &&
              cells.length > 0 &&
              cells.every((cell) => {
                const heading = headings[cell.cellIndex]
                return (
                  heading &&
                  cell.dataset.column === heading &&
                  getComputedStyle(cell, '::before').content.includes(heading) &&
                  cell.scrollWidth <= cell.clientWidth + 1
                )
              }),
          }
        }
        if (el.scrollWidth > el.clientWidth) {
          el.scrollLeft = el.scrollWidth
          const reachable = el.scrollLeft > 0 && el.getBoundingClientRect().right <= window.innerWidth
          el.scrollLeft = 0
          return { reflow: false, fits: reachable }
        }
        return { reflow: false, fits: true }
      })
    })
    assert(
      tables.some((t) => t.reflow) && tables.every((t) => t.fits),
      'Mobile rows need visible headings and reachable values within their cards',
    )
  }
  const preview = async () => {
    await button('预览操作', modal).click()
    await button('确认执行', modal).waitFor()
  }
  const confirm = async () => {
    await button('确认执行', modal).click()
    await modal.getByText('操作已完成').waitFor()
    await button('关闭窗口', modal).click()
  }
  const quick = async (name) => {
    await page.keyboard.press('Control+k')
    await modal.getByRole('searchbox').fill(name)
    await modal.getByRole('searchbox').press('Enter')
    await modal.getByRole('heading', { name, exact: true }).waitFor()
  }

  checkpoint('Reject invalid credentials and clear URL fragments')
  await page.goto(base + '/#token=invalid-test')
  await page.getByText(/令牌无效/).waitFor()
  assert(await page.evaluate(() => !location.hash && !sessionStorage.getItem('agentdrome.token')))
  await capture('login')
  await page.goto(link)
  await page.getByText('已停止', { exact: true }).first().waitFor()
  assert(await page.evaluate(() => !location.hash && Boolean(sessionStorage.getItem('agentdrome.token'))))
  const fleetPeer = page.getByRole('row').filter({ hasText: node.name }).filter({ hasText: '进入实例' })
  await fleetPeer.getByText('实时', { exact: true }).waitFor()
  await fleetPeer.getByText('SSH Hub', { exact: true }).waitFor()
  await fleetPeer.getByText('daemon', { exact: true }).waitFor()
  await capture('overview')
  await verifyFleetHistory({ page, fleetPeer, modal, capture, verifyMobileTables })
  await button('进入实例', fleetPeer).click()
  await button('切换节点，当前 ' + node.name).waitFor()
  await page.getByRole('heading', { name: 'Agent 实例' }).waitFor()
  assert.equal(await page.getByRole('navigation').getByRole('link', { name: '本机代理' }).count(), 0)
  await button('切换节点，当前 ' + node.name).click()
  await modal.getByRole('button', { name: /Studio/ }).click()
  await button('切换节点，当前 ' + hub.name).waitFor()
  await nav('概览')
  checkpoint('Reorganize navigation, reload browser preferences and open independent plugin pages')
  await verifyNavigation({ page, nav, capture, modal, button })
  checkpoint('Keep local and remote navigation preferences separate across switches and reloads')
  await verifyNodeLayouts({ page, button, modal, capture, local: hub.name, remote: node.name })
  await fleetPeer.getByText('实时', { exact: true }).waitFor()
  await page.setViewportSize({ width: 390, height: 844 })
  await verifyMobileTables()
  await capture('mobile')
  await button('打开导航').click()
  await modal.getByRole('link', { name: '节点管理' }).click()
  await page.getByRole('heading', { name: '节点管理' }).waitFor()
  const capabilities = page.getByRole('region', { name: '应用能力' })
  await capabilities.getByText('Grok Build', { exact: true }).waitFor()
  await verifyMobileTables()
  await capture('mobile-nodes')
  await capabilities.getByText('安装与权限说明').click()
  await capabilities.getByText(/agentdrome plugin install/).waitFor()
  await verifyMobileTables()
  await capture('mobile-node-capabilities')
  await capabilities.getByText('安装与权限说明').click()
  const guide = page.getByText(/配对向导 · /)
  await guide.click()
  const pendingDownload = page.waitForEvent('download')
  await page.getByRole('link', { name: '下载本机步骤' }).click()
  const download = await pendingDownload
  assert.equal(download.suggestedFilename(), 'agentdrome-pair-hub.txt')
  const checklist = readFileSync(await download.path(), 'utf8')
  assert(checklist.includes('agentdrome pair review node.public.json'))
  assert(checklist.includes('--expect "$PAIR_PLAN"'))
  assert(!checklist.includes('--endpoint'))
  await button('下一步').click()
  await page.getByText(/agentdrome pair review/).waitFor()
  await verifyMobileTables()
  await capture('mobile-pair-review')
  await guide.click()
  await page.setViewportSize({ width: 1366, height: 900 })
  assert.equal(await page.getByRole('region', { name: '节点列表' }).getByRole('row').count(), 3)
  await capture('nodes')
  await nav('Agent 实例')
  await page.getByText('已停止', { exact: true }).first().waitFor()
  await capture('agents')

  checkpoint('Enable a process plugin and reject a stale preview')
  await nav('插件管理')
  const suite = page.locator('details.suite').filter({ hasText: 'agentdrome suite install codex' })
  await suite.locator('summary').click()
  await suite.getByText('usage-rescan', { exact: true }).waitFor()
  await button('检查插件').click()
  await page.getByText(/已核对 .* 个插件/).waitFor()
  await page.getByText('依赖未授权 · demo', { exact: true }).waitFor()
  await page.setViewportSize({ width: 360, height: 800 })
  await verifyMobileTables()
  await page.setViewportSize({ width: 1366, height: 900 })
  await suite.locator('summary').click()
  const plugin = page.getByRole('article').filter({ hasText: '任务队列测试插件' })
  const pluginFilter = page.getByRole('searchbox', { name: '搜索插件' })
  await pluginFilter.fill('demo')
  await plugin.getByText(/项依赖未授权/).waitFor()
  await plugin.locator('summary').click()
  await plugin.getByText(/未授权依赖.*pricing.list/).waitFor()
  await capture('plugin-grants')
  await pluginFilter.clear()
  await button('启用', plugin).click()
  await preview()
  await confirm()
  await button('停用', plugin).waitFor()
  await quick('调整并发数')
  await field('workers').fill('3')
  await preview()
  await capture('plugin-preview')
  const resize = hub.json('invoke', 'queue.resize', '--input', '{"workers":5}', '--apply')
  assert.equal(resize.status, 'ok')
  await button('确认执行', modal).click()
  await modal.getByText(/目标或绑定已变化/).waitFor()
  assert.equal(hub.json('invoke', 'queue.inspect').result[0].workers, 5)
  await capture('conflict')
  await button('关闭窗口', modal).click()
  await quick('调整并发数')
  await field('workers').fill('3')
  await preview()
  await confirm()
  await quick('查看队列')
  await button('查询', modal).click()
  await modal.getByRole('cell', { name: '3', exact: true }).waitFor()
  await button('关闭窗口', modal).click()

  checkpoint('Unbind the exact capability and unregister the disabled test plugin')
  assert.equal(hub.json('plugin', 'bind', 'queue.inspect', 'demo', '--apply').status, 'ok')
  await button('刷新').click()
  const binding = page.getByRole('row').filter({ hasText: 'queue.inspect' })
  await button('解绑', binding).click()
  await preview()
  await confirm()
  await binding.waitFor({ state: 'hidden' })
  checkpoint('Preview a shared-state binding group')
  const accounts = page.getByRole('row').filter({ hasText: 'account.list' })
  await accounts.getByText('整组绑定').waitFor()
  assert.equal(await button('解绑', accounts).count(), 0)
  const group = hub.json('plugin', 'bind', 'provider.list', 'providers', '--apply').result.bindings
  assert(group.length > 1)
  await button('刷新').click()
  const providers = page.getByRole('row').filter({ hasText: 'provider.list' })
  await button('解绑', providers).click()
  await preview()
  await modal.getByText('将同时解除绑定 ' + group.length + ' 项能力').waitFor()
  for (const binding of group) assert((await modal.textContent()).includes(binding.capability))
  await capture('group-preview')
  await confirm()
  await providers.waitFor({ state: 'hidden' })
  await button('停用', plugin).click()
  await preview()
  await confirm()
  await button('启用', plugin).waitFor()
  await button('卸载', plugin).click()
  await preview()
  await modal.getByText('保留数据').waitFor()
  await confirm()
  await plugin.waitFor({ state: 'hidden' })

  checkpoint('Preview the managed selection transfer using a disabled adapter')
  hub.json('plugin', 'install', join(dirname(exe), 'agentdrome-codex-managed'), '--trust')
  await button('刷新').click()
  const transfer = 'plugin replace codex codex-managed --group managed --app codex'
  const command = page.getByText('agentdrome ' + transfer, { exact: true })
  await command.waitFor()
  assert.deepEqual(hub.json(...transfer.split(' ')).incompatible, [])
  await capture('managed-transfer')
  assert.equal(hub.json('plugin', 'uninstall', 'codex-managed', '--apply').status, 'ok')
  await button('刷新').click()
  await command.waitFor({ state: 'hidden' })

  checkpoint('Configure a synthetic rate by model and service tier')
  await quick('设置模型费率')
  await field('model').fill('sample-model')
  await field('tier').fill('priority')
  await field('input').fill('1')
  await field('cache_read').fill('0.5')
  await field('output').fill('2')
  await preview()
  await confirm()
  await quick('查看本机费率')
  await button('查询', modal).click()
  await modal.getByText('sample-model@priority').waitFor()
  await button('关闭窗口', modal).click()

  checkpoint('Create a hub account, assign it and activate its provider on the paired node')
  const billing = { requests: 0 }
  upstream = httpServer((req, res) => {
    req.resume()
    if (req.method === 'GET' && req.url === '/user/balance') {
      billing.requests++
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ balance_infos: [{ currency: 'CNY', total_balance: '37.50' }] }))
      return
    }
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(
      JSON.stringify({
        modelVersion: 'sample-model',
        usageMetadata: {
          promptTokenCount: 96,
          cachedContentTokenCount: 32,
          candidatesTokenCount: 16,
          serviceTier: 'priority',
        },
      }),
    )
  })
  upstream.listen(0, '127.0.0.1')
  await once(upstream, 'listening')
  await nav('账号与供应商')
  const agyLogin = page.locator('.login-list > div').filter({ hasText: 'Antigravity' })
  await button('登录指引', agyLogin).click()
  await button('查询', modal).click()
  await modal.getByText('agy', { exact: true }).waitFor()
  await button('我已完成，核实登录', modal).click()
  await modal.getByText('已登录', { exact: true }).waitFor()
  await modal.getByText(/不代表任何受管账号/).waitFor()
  assert.equal(await modal.getByText('已验证', { exact: true }).count(), 0)
  await capture('native-login')
  await button('关闭窗口', modal).click()
  await verifyLocalLogin({ page, hub, nav, modal, button, capture, checkpoint })
  // The fixture Codex has no signed-in workspace. No check may silently
  // refresh the login, request quota, or turn a missing proof into success.
  await button('核实默认工作区').click()
  assert.equal(await modal.getByRole('textbox').count(), 0)
  const proof = page.waitForRequest((req) =>
    req.url().endsWith('/invoke') && req.postDataJSON().capability === 'account.verify_default',
  )
  await button('开始核实', modal).click()
  assert.deepEqual((await proof).postDataJSON(), {
    node: hub.id, app: 'codex', instance: 'default', capability: 'account.verify_default',
    expected_plugin: 'codex', input: { quota: true, verify_default: true },
  })
  await modal.getByText(/未能确认默认工作区/).waitFor()
  assert.equal(await modal.getByText('已验证', { exact: true }).count(), 0)
  await capture('default-login')
  await page.setViewportSize({ width: 360, height: 800 })
  await capture('mobile-default-login')
  await page.setViewportSize({ width: 1366, height: 900 })
  await button('关闭窗口', modal).click()
  await button('添加账号').click()
  await field('name').fill('开发账号')
  await field('app').selectOption('agy')
  await field('kind').selectOption('api_key')
  await field('custody').selectOption('hub')
  await field('nodes').check()
  const dummy = 'synthetic-qa-key'
  await field('api_key').fill(dummy)
  await preview()
  assert(!(await modal.innerHTML()).includes(dummy))
  await confirm()
  const managedAccounts = page.locator('section.panel').filter({
    has: page.getByRole('heading', { name: '托管账号', exact: true }),
  })
  await managedAccounts.getByText('开发账号', { exact: true }).waitFor()
  await button('添加供应商').click()
  await field('name').fill('开发环境')
  await field('app').selectOption('agy')
  await field('account_id').selectOption({ index: 1 })
  assert.equal(await field('protocol').locator('option[value=responses]').count(), 0)
  await field('protocol').selectOption('gemini')
  assert.equal(await field('balance_method').inputValue(), 'none')
  await field('balance_method').selectOption('deepseek')
  assert(await field('base_url').evaluate((el) => el.required))
  await field('model').fill('sample-model')
  await field('base_url').fill('http://127.0.0.1:' + upstream.address().port)
  await capture('provider-form')
  await preview()
  await confirm()
  await page.getByText('请在授权节点启用').waitFor()
  await capture('accounts')
  await page.setViewportSize({ width: 360, height: 780 })
  await verifyMobileTables()
  await capture('mobile-accounts')
  await page.setViewportSize({ width: 1366, height: 900 })
  await waitFor(
    () => node.json('invoke', 'provider.list').result.providers.some((p) => p.assigned),
    'No assigned provider received',
  )
  await page.getByRole('button', { name: /切换节点，当前/ }).click()
  await modal.getByRole('button', { name: /Worker/ }).click()
  await page.getByText('中心分配').waitFor()
  assert.equal(await button('核实默认工作区').count(), 0)
  assert.equal(await button('核实本机登录').count(), 0)
  assert.equal(await button('核实受管登录').count(), 0)
  assert.equal(await button('本机代理').count(), 0)
  await button('登录指引', agyLogin).click()
  await button('查询', modal).click()
  await modal.getByText(/目标节点本机的控制台/).waitFor()
  assert.equal(await button('我已完成，核实登录', modal).count(), 0)
  await button('关闭窗口', modal).click()
  assert.equal(await button('编辑').count(), 0)
  assert.equal(await button('删除').count(), 0)
  assert.equal(await button('添加账号').count(), 0)
  await button('启用').click()
  await preview()
  await modal.getByText('受管 CLI', { exact: true }).waitFor()
  await capture('activation')
  await confirm()

  checkpoint('Collect a synthetic local session without a quota lookup')
  const timestamp = new Date().toISOString()
  const samples = [
    { timestamp, type: 'session_meta', payload: { id: 'sample' } },
    { timestamp, type: 'turn_context', payload: { model: 'sample-model', service_tier: 'priority' } },
    {
      timestamp,
      type: 'event_msg',
      payload: {
        type: 'token_count',
        info: { last_token_usage: { input_tokens: 128, output_tokens: 24 } },
      },
    },
  ]
  writeFileSync(
    join(node.sessions, 'rollout-sample.jsonl'),
    samples.map((line) => JSON.stringify(line)).join('\n') + '\n',
  )
  await nav('用量与配额')
  const codexStatus = page.getByRole('row').filter({ hasText: 'Codex' }).filter({ hasText: '尚未采集用量' })
  await codexStatus.waitFor()
  await button('查看全部时间').waitFor()
  const assigned = page.getByRole('row').filter({ hasText: '仅中心可查' })
  await assigned.waitFor()
  assert(await button('仅查询', assigned).isDisabled())
  assert.equal(billing.requests, 0)
  await button('刷新').click()
  await page.getByText('所选时段暂无用量记录').waitFor()
  assert.equal(node.json('invoke', 'telemetry.summary').result.requests, 0)
  await capture('usage-first-run')
  await button('同步 Codex').click()
  assert(await field('usage').isChecked())
  assert(!(await field('quota').isChecked()))
  await preview()
  assert.equal(node.json('invoke', 'telemetry.summary').result.requests, 0)
  await confirm()
  await page.getByText('128 / 24', { exact: true }).first().waitFor()
  await codexStatus.waitFor({ state: 'detached' })
  assert.equal(node.json('invoke', 'telemetry.health', '--app', 'codex').result.usage.remaining, 0)
  await page.getByText(/档位 priority/).waitFor()
  await waitFor(
    () => hub.json('invoke', 'telemetry.summary').result.requests === 1,
    'Usage was not acknowledged by the hub',
  )

  checkpoint('Opt in to a synthetic quota observation and verify delivery')
  await button('同步 Antigravity').click()
  await field('usage').uncheck()
  await field('quota').check()
  await preview()
  await confirm()
  await page.getByText('已用 25%', { exact: true }).waitFor()
  await page.getByRole('row').filter({ hasText: 'Antigravity' }).filter({ hasText: '尚未采集用量' }).waitFor()
  await waitFor(
    () => hub.json('invoke', 'telemetry.quota').result.observations.length === 1,
    'Quota was not acknowledged by the hub',
  )
  await button('刷新').click()
  await page
    .getByRole('row')
    .filter({ hasText: 'Antigravity' })
    .getByRole('cell', { name: '0', exact: true })
    .waitFor()
  await button('网关实测').waitFor()
  await page.getByText('已用 25%', { exact: true }).waitFor()
  await capture('usage')
  await page.setViewportSize({ width: 360, height: 780 })
  await verifyMobileTables()
  await capture('mobile-usage')
  await page.setViewportSize({ width: 1366, height: 900 })

  checkpoint('Surface unavailable quota as a failed operation')
  await button('同步 Codex').click()
  await field('usage').uncheck()
  await field('quota').check()
  await preview()
  await button('确认执行', modal).click()
  await modal.getByText(/操作未完成/).waitFor()
  await capture('failed-quota')
  await button('关闭窗口', modal).click()

  checkpoint('Compare a local proxy receipt on a paired node, then reprice only on that device')
  await verifyNodeLedger({
    browser, page, hub, node, button, modal, capture, verifyMobileTables, waitFor, port: upstream.address().port,
  })
  checkpoint('Observe a real gateway round trip to the synthetic upstream')
  await node.sendSample()
  await waitFor(
    () => hub.json('invoke', 'telemetry.summary', '--input', '{"channel":"gateway"}').result.requests === 1,
    'No gateway measurement',
  )
  assert.equal(hub.json('invoke', 'telemetry.summary').result.requests, 1)
  checkpoint('Disconnect the selected peer and return home')
  await stop(edge)
  await waitFor(() => !online(), 'Peer remained online')
  await button('刷新').click()
  await button('返回本机').waitFor()
  await capture('offline')
  await button('返回本机').click()
  await nav('概览')
  await fleetPeer.getByText('历史记录', { exact: true }).waitFor()
  assert(await button('进入实例', fleetPeer).isDisabled())
  await capture('fleet-history')
  await verifyFleetHistory({ page, fleetPeer, modal, capture, offline: true })
  checkpoint('Keep gateway measurements separate from reported usage')
  await nav('用量与配额')
  await page.getByText('128 / 24', { exact: true }).first().waitFor()
  await button('网关实测').click()
  await page.getByText('64 / 16', { exact: true }).first().waitFor()
  await page.getByText(/档位 priority.*服务响应/).waitFor()
  // Synthetic USD rate per million: (64*1 + 16*2 + 32*0.5) / 1_000_000.
  await page.getByText('$0.000112', { exact: true }).first().waitFor()
  assert.equal(await page.getByText('128 / 24', { exact: true }).count(), 0)
  await capture('gateway')
  await page.getByLabel('筛选应用').selectOption('codex')
  await page.getByText('所选范围暂无网关回包用量').waitFor()
  await button('本地会话与导入').click()
  await page.getByText('128 / 24', { exact: true }).first().waitFor()
  checkpoint('Verify a hub-only billing target, confirm an exact refresh and inspect its history')
  await verifyQuota({ page, hub, modal, billing, button, preview, confirm, capture, verifyMobileTables })
  await nav('操作记录')
  await page.getByText('queue.resize', { exact: true }).first().waitFor()
  await capture('audit')
  checkpoint('Compare history reports with CLI, switch dashboard plugins and inspect mobile charts')
  await verifyAnalysis({ page, hub, nav, button, modal, billing, capture, verifyMobileTables })
  checkpoint('Review two legacy snapshots and reprice only the selected historical page')
  await verifyMaintenance({ page, hub, temp, nav, button, quick, modal, field, preview, confirm, capture })
  checkpoint('Verify explicit local proxy setup, public evidence, revocation and mobile layout')
  await verifyProxy({
    page,
    hub,
    nav,
    button,
    modal,
    field,
    preview,
    confirm,
    capture,
    verifyMobileTables,
    hasWeighted,
    hasFilters,
  })
  checkpoint('Pin local proxy callers to a provider revision, update their budget and revoke')
  await verifyCallers({ page, hub, nav, button, modal, field, preview, confirm, capture, verifyMobileTables })
  checkpoint('Transfer account metadata via CLI, reauthorize in the console and verify rollback')
  await verifyAccountTransfer({
    page, hub, candidate: join(dirname(exe), 'agentdrome-accounts-reauth'),
    nav, button, modal, field, preview, confirm, capture, verifyMobileTables,
  })
  checkpoint('Save local indexing settings and verify browser trust across a restart')
  await verifyLocal({
    page,
    button,
    modal,
    nav,
    capture,
    verifyMobileTables,
    hub,
    restart: async () => {
      await stop(center)
      await hub.serve('--port', new URL(base).port)
    },
  })
  checkpoint('Read isolated Codex conversations and revoke the independent grant')
  await verifyReader({ page, hub, button, modal, nav, capture })
  checkpoint('Apply one inherited template, check MCP ownership and restore the original files')
  await verifyProjects({ page, hub, nav, button, modal, field, preview, confirm, capture, verifyMobileTables })
  checkpoint('Compare offline routing choices, quotas and costs against the CLI')
  await verifySimulation({ page, hub, nav, button, capture, verifyMobileTables })
  checkpoint('Confirm and revoke a synthetic short-term delegation via generic controls')
  await verifyDelegation({ page, hub, exe, nav, quick, preview, confirm, field, capture })
  assert.equal(errors.length, 0, 'Unexpected browser errors')
}

try {
  const onlyExtra = process.argv.includes('--extra-usage')
  if (onlyExtra) browser = await chromium.launch({ args: ['--no-proxy-server'], headless: true })
  else await verify()
  const single = join(dirname(exe), 'agentdrome-usage-claude')
  if (onlyExtra || existsSync(single)) {
    checkpoint('Verify isolated opt-in collection for one application')
    await verifySingleUsage(browser, host('standalone', 'Claude', 'single-source'), single)
  }
  const collector = join(dirname(exe), 'agentdrome-extra-usage')
  if (onlyExtra || existsSync(collector)) {
    checkpoint('Verify optional session collector in a separate disposable home')
    await verifyExtraUsage(browser, host('standalone', 'Sources'), collector)
  }
  if (existsSync(single) && existsSync(collector)) {
    checkpoint('Resolve one overlapping application without duplicating its source')
    await verifyCollectorBinding(browser, host('standalone', 'Binding', 'source-binding'), single, collector)
  }
  console.log(onlyExtra ? 'Passed optional session collector checks.' : 'Passed. Screenshots in target/verification/web-*.png')
} catch (error) {
  const safe = String(error.message)
    .replace(/#token=[^\s"']+/g, '#token=…')
    .replace(/[0-9a-f]{64}/gi, '…')
  console.error('Failed during ' + stage + '\n' + safe.slice(0, 900))
  process.exitCode = 1
} finally {
  upstream?.closeAllConnections()
  upstream?.close()
  await browser?.close()
  for (const proc of children.reverse()) await stop(proc)
  rmSync(temp, { recursive: true, force: true })
}
