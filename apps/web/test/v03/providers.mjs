// W08. The real host, v1 plugins and supervised client use the browser's
// choices. Only the external client and upstream are disposable substitutes.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readlinkSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { bindLogin, installLogins } from './login-fixture.mjs'
import { closeManagement, management, prepareConsole, review } from './pairing-fixture.mjs'
import {
  connectInstance, createInstance, instance, observations, openInstances, sendText, startInstance, stopInstance,
} from './instances-fixture.mjs'
import { addCredential, addProvider, client, openProviders, upstream } from './providers-fixture.mjs'

const step = text => console.log('W08 · ' + text)
const label = '交互式代理样本'
const plain = 'ordinary-model'
const called = 'proxy-model'
const message = 'private-fixture-turn-content'
const limits = 'fixture-budget'

function read(host, file, statement) {
  const db = new DatabaseSync(join(host.state, file), { readOnly: true, timeout: 2000 })
  try { return db.prepare(statement).all() } finally { db.close() }
}

function inspect(host, key) {
  const audit = read(host, 'host.sqlite3', 'SELECT entry FROM audit ORDER BY seq').map(row => JSON.parse(row.entry))
  const settings = read(host, 'host.sqlite3', "SELECT v FROM kv WHERE k LIKE 'management.%'")
  const entries = JSON.stringify({ audit, settings })
  for (const forbidden of [key, message, 'adp-', 'private-fixture-token', 'private-instance-diagnostic']) {
    assert(!entries.includes(forbidden), 'Sensitive data reached the operation log')
  }
  const saved = read(host, 'data/accounts/accounts.sqlite3', 'SELECT public,secret FROM accounts WHERE secret IS NOT NULL')
  assert.equal(saved.length, 1)
  assert(!Buffer.from(saved[0].secret).includes(key))
  assert(!saved[0].public.includes(key))
  const attempts = read(host, 'data/proxy/routes.sqlite3',
    "SELECT request_id,attempt_number,outcome FROM attempts WHERE app='codex' ORDER BY seq")
  assert.deepEqual(attempts.map(row => row.attempt_number), [1, 1])
  assert.equal(new Set(attempts.map(row => row.request_id)).size, 2)
  assert.equal(attempts[0].outcome, 'success')
  assert(['unknown', 'failed'].includes(attempts[1].outcome))
  for (const name of ['credential', 'discover', 'probe', 'configure', 'start', 'caller', 'revoke', 'disable']) {
    const events = audit.filter(entry => entry.capability === 'providers.' + name && entry.status === 'ok')
    assert.equal(events.length, 1, 'Unexpected successful operations for ' + name)
  }
}

function processRecord(host, proxy, model) {
  const run = observations(host).filter(row => row.event === 'spawn').at(-1)
  assert(run && run.model === model)
  assert.equal(run.provider, proxy ? 'agentdrome_proxy' : 'openai')
  assert.equal(readlinkSync('/proc/' + run.pid + '/cwd'), run.cwd)
  const args = readFileSync('/proc/' + run.pid + '/cmdline', 'utf8')
  assert(!args.includes('adp-') && !args.includes('mock-key-') && !args.includes(message))
  assert.equal(args.includes('agentdrome_proxy'), proxy)
  assert.equal(existsSync(join(run.home, 'auth.json')), !proxy)
  return run
}

async function catalog(page, server, details) {
  step('Enroll target credentials through WebAuthn without leaking or contacting an upstream')
  const panel = await openProviders(page)
  await panel.getByText('暂无本机 API 供应商', { exact: true }).waitFor()
  await addCredential(page, details, { cancel: true })
  await addCredential(page, details)
  await addProvider(page, details)
  assert.deepEqual(server.calls, [])
  const viewport = page.viewportSize()
  await page.setViewportSize({ width: 360, height: 780 })
  assert(await panel.evaluate(dialog => dialog.scrollWidth <= dialog.clientWidth + 1 &&
    document.documentElement.scrollWidth <= innerWidth), 'Supplier directory overflows narrow screens')
  await page.setViewportSize(viewport)
  step('Authorize one network check and one model discovery, edit the selected model and restore it')
  const card = panel.getByRole('article', { name: details.name, exact: true })
  await button(card, '检查连通性').click()
  await review(page, { cancel: true, expected: ['GET', '/v1/models', 'providers.network'] })
  assert.deepEqual(server.calls, [])
  await button(card, '检查连通性').click()
  await review(page, { expected: ['GET', '/v1/models'] })
  await panel.getByText(/连通性检查完成/).waitFor()
  await button(card, '联网刷新模型').click()
  await review(page, { expected: ['GET', '/v1/models', 'providers.network'] })
  await panel.getByText(/已更新模型目录/).waitFor()
  assert.equal(server.calls.length, 2)
  assert(server.calls.every(r => r.authorized && r.path === '/v1/models' && r.method === 'GET'))
  await button(card, '修改供应商与模型').click()
  await panel.getByLabel('从已保存的模型目录选择').selectOption('other-model')
  await button(panel, '预览保存供应商').click()
  await review(page, { expected: ['other-model', called] })
  await card.getByText(/修订 2 · other-model/).waitFor()
  await button(panel, '查看历史版本').click()
  await button(panel, '恢复此版本').click()
  await review(page, { expected: [called, 'other-model'] })
  await card.getByText(/修订 3 · proxy-model/).waitFor()
  await addProvider(page, { ...details, name: '候选乙' })
  await button(card, '选择此供应商').click()
  await button(panel, '添加备选').click()
  await panel.getByRole('combobox', { name: '备选供应商 1', exact: true }).selectOption(
    { label: '候选乙 · proxy-model · responses · 修订 1' })
  await panel.getByLabel('权重', { exact: true }).first().fill('3')
  await panel.getByLabel('权重', { exact: true }).last().fill('7')
  await button(panel, '离线比较策略').click()
  await panel.getByText('离线比较 · 未发送请求').waitFor()
  assert.equal(server.calls.length, 2)
  await button(panel, '预览启用代理').click()
  await review(page, { expected: [details.name, '候选乙', called, details.endpoint, 'providers.configure'] })
  await panel.getByText('代理已就绪 · ' + called, { exact: true }).waitFor()
  await panel.getByText(/账号修订 1 · 权重 3/).waitFor()
  await panel.getByText(/账号修订 1 · 权重 7/).waitFor()
}

async function ordinarySession(browser, host) {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  try {
    const page = await context.newPage()
    const { web } = JSON.parse(readFileSync(join(host.state, 'endpoint.json'), 'utf8'))
    await page.goto(host.origin + '/#token=' + web)
    await button(page, '登录与权限').click()
    await page.getByText(/普通浏览器连接/).waitFor()
    assert.equal(await button(page, '管理中心').count(), 0)
    assert.equal(await button(page, '按次代理启动').count(), 0)
  } finally {
    await context.close()
  }
}

async function caller(page) {
  step('Pin the caller to a reviewed supplier revision, model, concurrency and daily attempts')
  const panel = management(page)
  await button(panel, '新增调用方').click()
  await panel.getByLabel('调用方 ID').fill(limits)
  await panel.getByLabel('每日尝试次数').fill('3')
  await button(panel, '预览调用限额').click()
  await review(page, { expected: [limits, 'providers.callers', called] })
  await panel.getByText(limits + ' · 修订 1 · 可用').waitFor()
  await closeManagement(page)
}

async function launch(machine, server, details) {
  const { page, host } = machine
  step('Bind a real supervised fixture, verify ordinary startup bypasses the configured proxy')
  await bindLogin(page, host, '原生会话')
  await createInstance(page, label, { model: plain })
  await startInstance(page, label)
  const ordinary = processRecord(host, false, plain)
  await connectInstance(page, label)
  await sendText(page, label, 'local-only-example')
  await instance(page, label).getByText('模拟回复：local-only-example').waitFor()
  await stopInstance(page, label)
  assert.equal(server.calls.length, 2)
  step('Launch exactly one process through a temporary route and check the active model')
  const panel = await openProviders(page, '路由与启动')
  const box = panel.getByRole('combobox', { name: '交互式实例', exact: true })
  const budget = panel.getByRole('combobox', { name: '本次调用方', exact: true })
  await box.selectOption({ index: 1 })
  await budget.selectOption(limits)
  await button(panel, '按次代理启动').click()
  await review(page, { cancel: true, expected: [label, called, details.endpoint, limits, 'providers.start'] })
  assert.equal(observations(host).filter(row => row.event === 'spawn').length, 1)
  await box.selectOption({ index: 1 })
  await budget.selectOption(limits)
  await button(panel, '按次代理启动').click()
  await review(page, { expected: [label, called, details.endpoint, limits, 'providers.start'] })
  await panel.getByText(/代理进程运行中/).waitFor()
  const proxy = processRecord(host, true, called)
  assert.equal(proxy.cwd, ordinary.cwd)
  assert.notEqual(proxy.home, ordinary.home)
  assert.equal(server.calls.length, 2)
  return { ordinary, proxy }
}

async function turns(machine, server, runs) {
  const { page, host } = machine
  const panel = management(page)
  const row = instance(page, label)
  step('Verify one successful turn, one lost upstream reply and no replay')
  await openInstances(page)
  await connectInstance(page, label)
  await sendText(page, label, message)
  await row.getByText('模拟上游已完成').waitFor()
  assert.equal(server.calls.length, 3)
  server.dropReplies()
  await sendText(page, label, message + '-dropped')
  await row.getByText(/代理返回 50\d|代理连接已关闭/).waitFor()
  assert.equal(server.calls.length, 4)
  for (const req of server.calls.slice(2)) {
    assert.deepEqual(req, { method: 'POST', path: '/v1/responses', model: called, authorized: true })
  }
  await openProviders(page, '请求路径')
  const attempts = panel.getByRole('row').filter({ hasText: '本机代理 →' })
  await attempts.filter({ hasText: '成功' }).waitFor()
  await attempts.filter({ hasText: /失败|结果未知/ }).waitFor()
  assert.equal(await attempts.count(), 2)
  step('Revoke the active caller, prevent any new upstream call, stop and return to ordinary startup')
  await button(panel, '路由与启动').click()
  await panel.getByText(/今日已尝试 2 \/ 3/).waitFor()
  await button(panel, '撤销调用方').click()
  await review(page, { expected: [limits, 'providers.callers'] })
  await panel.getByText(limits + ' · 修订 2 · 已撤销').waitFor()
  await openInstances(page)
  await connectInstance(page, label)
  await sendText(page, label, message + '-revoked')
  await row.getByText('代理返回 403').waitFor()
  assert.equal(server.calls.length, 4)
  await stopInstance(page, label)
  assert(!existsSync(runs.proxy.home), 'The temporary proxy profile was not removed')
  assert(!existsSync('/proc/' + runs.proxy.pid))
  await openProviders(page, '路由与启动')
  await button(panel, '停用代理').click()
  await review(page, { expected: ['providers.configure', called] })
  await panel.getByText(/尚未启用代理/).waitFor()
  await openInstances(page)
  await startInstance(page, label)
  assert.equal(processRecord(host, false, plain).home, runs.ordinary.home)
  await stopInstance(page, label)
  assert.equal(server.calls.length, 4)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const server = await upstream()
let machine
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  const external = []
  context.on('weberror', error => errors.push(error.error().name))
  await context.route('**/*', route => {
    if (new URL(route.request().url()).hostname === 'localhost') return route.continue()
    external.push('unexpected external browser request')
    return route.abort()
  })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Provider fixture' })
  const { page, host } = machine
  const details = { name: '候选甲', model: called, endpoint: server.endpoint, credential: server.credential }
  installLogins(host, { codexFallback: client })
  await catalog(page, server, details)
  await caller(page)
  await ordinarySession(browser, host)
  const runs = await launch(machine, server, details)
  await turns(machine, server, runs)
  inspect(host, server.credential)
  assert(await page.evaluate(secret => !document.body.textContent.includes(secret) &&
    !JSON.stringify(sessionStorage).includes(secret) && !JSON.stringify(localStorage).includes(secret), server.credential))
  assert.deepEqual(errors, [])
  assert.deepEqual(external, [])
  step('PASS')
} finally {
  await machine?.close()
  await browser.close()
  await server.close()
}
