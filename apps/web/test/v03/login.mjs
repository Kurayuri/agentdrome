// W06. A fresh node, a real browser + virtual passkey and synthetic native
// clients. No direct management calls, preseeded accounts or external login.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import { closeManagement, management, prepareConsole, review } from './pairing-fixture.mjs'
import { account, calls, chooseLogin, createLogin, installLogins, mode, openLogin, startDevice } from './login-fixture.mjs'

const progress = page => management(page).getByRole('region', { name: '登录进度' })
const step = message => console.log('[login] ' + message)
const selected = (page, name) => account(page, name).getByText(/当前选择/).waitFor()

function inspect(host) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const events = db.prepare('SELECT entry FROM audit').all().map(row => JSON.parse(row.entry))
    const journal = db.prepare('SELECT v FROM kv WHERE k LIKE ?').all('management.%')
    const payload = JSON.stringify({ events, journal })
    for (const forbidden of ['TEST-1234', 'auth.openai.com', 'private-fixture', 'invalid.example', host.home]) {
      assert(!payload.includes(forbidden), 'Login material in persisted management state')
    }
    assert(events.some(event => event.capability === 'login.cancel'))
    assert(events.some(event => event.capability === 'login.bind'))
    assert(events.some(event => event.capability === 'login.select'))
    assert(!existsSync(join(host.home, '.codex', 'auth.json')), 'Changed the default user login')
  } finally {
    db.close()
  }
}

async function cancelAndRetry({ page, host }) {
  const panel = management(page)
  await openLogin(page)
  await createLogin(page, 'First')
  const login = account(page, 'First')
  await button(login, '设备码登录').click()
  await review(page, { cancel: true, expected: ['First'] })
  assert.deepEqual(calls(host), [], 'Preview started a client')
  await startDevice(page, 'First')
  await closeManagement(page)
  assert(!await page.getByText('TEST-1234', { exact: true }).count())
  await openLogin(page)
  await progress(page).getByText('TEST-1234', { exact: true }).waitFor()
  await button(panel, '取消本次登录').click()
  await review(page, { expected: ['First'], privateText: 'TEST-1234' })
  await progress(page).getByText(/本次等待已取消/).waitFor()
  assert.equal(calls(host).filter(method => method === 'account/login/cancel').length, 1)
  await startDevice(page, 'First')
  if (!process.argv.includes('--wait-for-timeout')) mode(host, 'expired')
  await progress(page).getByText(/本次登录已过期/).waitFor({ timeout: 250_000 })
  assert.equal(await panel.getByText('TEST-1234', { exact: true }).count(), 0)
  mode(host, 'hold')
  await startDevice(page, 'First')
  mode(host, 'complete')
  await chooseLogin(page, 'First')
  assert.equal(calls(host).filter(method => method === 'account/read').length, 4)
}

async function switchAccounts({ page, host }) {
  const panel = management(page)
  await createLogin(page, 'Second')
  mode(host, 'hold')
  await startDevice(page, 'Second')
  mode(host, 'complete')
  await button(panel, '核实并选择账号').click()
  // A different user in the same workspace must not inherit a pending approval.
  mode(host, 'different-user')
  await review(page, { expected: ['Second'] })
  await panel.getByText(/操作未完成/).waitFor()
  await selected(page, 'First')
  mode(host, 'complete')
  await button(account(page, 'Second'), '回读身份').click()
  await review(page, { expected: ['Second'] })
  await chooseLogin(page, 'Second')
  const first = account(page, 'First')
  await button(first, '切换至此账号').click()
  // This time the native file and the runtime disagree about the workspace.
  mode(host, 'mismatch')
  await review(page, { expected: ['First'] })
  await panel.getByText(/操作未完成/).waitFor()
  await selected(page, 'Second')
  mode(host, 'complete')
  await button(first, '切换至此账号').click()
  await review(page, { expected: ['First'] })
  await selected(page, 'First')
  assert.equal(await account(page, 'Second').getByText(/当前选择/).count(), 0)
}

async function rejectUntrusted({ page, host }) {
  await createLogin(page, 'Other')
  const other = account(page, 'Other')
  const before = calls(host).filter(method => method === 'account/login/start').length
  for (const [fault, expected] of [
    ['wrong-profile', /未使用所选受管目录/],
    ['bad-url', /当前客户端未提供可用的授权/],
    ['mismatch', /账号和工作区证据不完整/],
    ['complete', /已有登录文件/],
  ]) {
    mode(host, fault)
    await button(other, '设备码登录').click()
    await review(page, { expected: ['Other'] })
    await progress(page).getByText(expected).waitFor()
    assert.equal(await button(progress(page), '核实并选择账号').count(), 0)
    assert.equal(await progress(page).getByRole('link').count(), 0)
    await selected(page, 'First')
  }
  assert.equal(calls(host).filter(method => method === 'account/login/start').length - before, 2)
}

async function targetInteraction({ page, host }) {
  const panel = management(page)
  await button(panel, 'Antigravity').click()
  await createLogin(page, 'Shared')
  mode(host, 'legacy')
  await button(account(page, 'Shared'), '本机登录指引').click()
  await review(page, { expected: ['Shared'] })
  await progress(page).getByText(/当前版本未提供可用的登录状态回读/).waitFor()
  await progress(page).getByText(/目标机.*运行服务的系统用户.*数据目录/).waitFor()
  await progress(page).getByText(/自定义目录.*AGENTDROME_HOME.*launch 前用 --home/).waitFor()
  await progress(page).getByText(/^agentdrome launch agy --account [a-f0-9-]{36}$/i).waitFor()
  assert(!(await progress(page).innerText()).includes(host.home), 'Login instructions disclosed a target path')
  mode(host, 'agy-complete')
  await progress(page).getByText(/客户端报告已登录/).waitFor()
  assert.equal(await button(panel, '核实并选择账号').count(), 0)
  assert(!(await panel.innerText()).includes('private-fixture'))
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
  machine = await prepareConsole(context, { role: 'standalone', name: 'Login' })
  const { host, page } = machine
  installLogins(host)
  const errors = []
  page.on('pageerror', error => errors.push(error.name))
  step('Preview, cancel a pending device authorization, expire and retry')
  await cancelAndRetry(machine)
  step('Verify the user and workspace again before binding or switching')
  await switchAccounts(machine)
  step('Reject unexpected homes, untrusted links, identity mismatches and overwrites')
  await rejectUntrusted(machine)
  step('Show target-only AGY interaction and check status without binding')
  await targetInteraction(machine)
  await closeManagement(page)
  step('A restart preserves approved selections and never replays a login')
  const before = calls(host)
  await host.restart()
  await loginAdmin(page, host)
  await openLogin(page)
  await selected(page, 'First')
  assert.deepEqual(calls(host), before)
  assert(!(await page.locator('body').innerText()).includes('private-fixture'))
  inspect(host)
  assert.deepEqual(external, [])
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  try { await machine?.close() } finally { await browser.close() }
}
