// W07. All account, process and interaction operations go through visible UI.
// OS and SQLite observations are read-only and independent from the API.
import assert from 'node:assert/strict'
import { existsSync, readlinkSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import { bindLogin, installLogins, mode } from './login-fixture.mjs'
import { closeManagement, management, prepareConsole, review } from './pairing-fixture.mjs'
import {
  connectInstance, createInstance, instance, instanceClient, observations,
  openInstances, sendText, startInstance, stopInstance,
} from './instances-fixture.mjs'

const step = text => console.log('[instances] ' + text)
const matches = (host, kind) => observations(host).filter(row => row.event === kind)
const deleted = row => row.waitFor({ state: 'hidden' })
const secret = 'private-instance-body-测试文字'
const background = '后台检查'
const interactive = '交互检查'

function running(host, model) {
  const spawn = matches(host, 'spawn').at(-1)
  assert(spawn && Number.isSafeInteger(spawn.pid))
  assert.equal(spawn.model, model)
  assert.equal(spawn.provider, 'openai')
  assert(spawn.cwd.startsWith(join(host.state, 'workspaces') + '/'))
  assert(spawn.cwd.endsWith('/default'))
  assert(spawn.home.startsWith(join(host.state, 'data/codex/account-')))
  assert.equal(readlinkSync('/proc/' + spawn.pid + '/cwd'), spawn.cwd)
  const args = readFileSync('/proc/' + spawn.pid + '/cmdline', 'utf8').split('\0')
  assert(args.includes('app-server') && args.includes('shell_tool') && args.includes('stdio://'))
  assert(!args.some(a => a.includes(secret)))
  return spawn
}

function stopped(host, run) {
  assert(!existsSync('/proc/' + run.pid), 'Process survived stop')
  assert(matches(host, 'exit').some(e => e.pid === run.pid), 'Client did not close cleanly')
}

async function remove(page, name) {
  const card = instance(page, name)
  await button(card, '删除').click()
  await review(page, { expected: [name, 'instances.manage'] })
  await deleted(card)
}

function inspect(host) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const audit = db.prepare('SELECT entry FROM audit').all().map(row => JSON.parse(row.entry))
    const management = db.prepare("SELECT v FROM kv WHERE k LIKE 'management.%'").all()
    const persisted = JSON.stringify({ audit, management })
    for (const privateData of [secret, 'private-instance-diagnostic', 'private-fixture-token', 'TEST-1234']) {
      assert(!persisted.includes(privateData), 'Private instance material leaked into durable state')
    }
    assert(!JSON.stringify(audit).includes(host.home))
    const sends = audit.filter(row => row.capability === 'instances.send')
    assert.equal(sends.filter(a => a.status === 'ok').length, 1)
    assert.equal(sends.filter(a => a.status === 'cancelled').length, 1)
  } finally { db.close() }
}

async function runBackground({ page, host }) {
  await createInstance(page, background, { mode: 'background', model: 'background-test' })
  await startInstance(page, background, { cancel: true })
  assert.deepEqual(observations(host), [], 'Listing, creating or cancelling started a client')
  await startInstance(page, background)
  const row = instance(page, background)
  const run = running(host, 'background-test')
  await row.getByText(new RegExp('PID ' + run.pid)).waitFor()
  await connectInstance(page, background)
  await row.getByText(/后台服务正在运行/).waitFor()
  assert.equal(await button(row, '预演发送').count(), 0)
  assert.equal(matches(host, 'thread/start').length, 0)
  await button(row, '断开连接').click()
  assert.equal(running(host, 'background-test').pid, run.pid)
  await stopInstance(page, background)
  await row.getByText(/退出码 0/).waitFor()
  stopped(host, run)
  await remove(page, background)
  assert(existsSync(run.cwd) && existsSync(join(run.home, 'auth.json')))
}

async function runInteractive({ page, host }) {
  await createInstance(page, interactive)
  const row = instance(page, interactive)
  mode(host, 'different-user')
  await button(row, '启动').click()
  await review(page, { expected: [interactive] })
  await management(page).getByText(/操作未完成/).waitFor()
  assert.equal(matches(host, 'spawn').length, 1, 'A changed login reached the instance')
  mode(host, 'complete')
  await startInstance(page, interactive)
  const run = running(host, 'demo')
  await connectInstance(page, interactive)
  await sendText(page, interactive, secret, { cancel: true })
  assert.equal(matches(host, 'turn/start').length, 0)
  await sendText(page, interactive, secret)
  const reply = row.getByText('模拟回复：' + secret, { exact: true })
  await reply.waitFor()
  await button(row, '断开连接').click()
  await deleted(reply)
  await closeManagement(page)
  await openInstances(page)
  await connectInstance(page, interactive)
  await reply.waitFor()
  assert.equal(running(host, 'demo').pid, run.pid)
  assert.equal(matches(host, 'turn/start').length, 1)
  await button(row, '重启').click()
  await review(page, { expected: [interactive, 'instances.control'] })
  const restarted = running(host, 'demo')
  assert.notEqual(restarted.pid, run.pid)
  assert.equal(restarted.home, run.home)
  assert.equal(restarted.cwd, run.cwd)
  stopped(host, run)
  await row.getByText(new RegExp('PID ' + restarted.pid)).waitFor()
  await connectInstance(page, interactive)
  assert.equal(await reply.count(), 0)
  assert.equal(matches(host, 'turn/start').length, 1, 'Restart resent a message')
  await stopInstance(page, interactive)
  stopped(host, restarted)
  await row.getByText(/退出码 0/).waitFor()
  await closeManagement(page)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let machine
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const external = []
  await context.route('**/*', route => {
    const host = new URL(route.request().url()).hostname
    if (host === 'localhost') return route.continue()
    external.push(host)
    return route.abort()
  })
  machine = await prepareConsole(context, { role: 'standalone', name: 'Instances' })
  const { page, host } = machine
  const errors = []
  page.on('pageerror', error => errors.push(error.name))
  installLogins(host, { codexFallback: instanceClient })
  step('Bind a synthetic Codex account through official-login controls')
  await bindLogin(page, host, '受管登录')
  step('Confirm process, cwd, read-only background output and actual exit')
  await runBackground(machine)
  step('Check account drift, one confirmed turn, detach, reconnect, restart and stop')
  await runInteractive(machine)
  step('A host restart keeps settings without replaying a launch or message')
  const before = observations(host)
  await host.restart()
  await loginAdmin(page, host)
  await openInstances(page)
  await button(instance(page, interactive), '启动').waitFor()
  assert.equal(await instance(page, interactive).getByRole('log').count(), 0)
  assert.deepEqual(observations(host), before)
  await remove(page, interactive)
  inspect(host)
  assert.deepEqual(external, [])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  try { await machine?.close() } finally { await browser.close() }
}
