// W02. No management API calls, preloaded credentials or edited host state.
// A virtual authenticator stands in for the platform's biometric prompt.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { verifyHttps } from './identity-https.mjs'
import { button, createHost, loginAdmin, registerAdmin, reauthenticate, virtualAuthenticator } from './identity-fixture.mjs'

const modal = page => page.getByRole('dialog', { name: '登录与权限' })
const dimensions = async page => {
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'Horizontal overflow')
}
const step = message => console.log('W02 · ' + message)

async function logout(page) {
  await button(page, '登录与权限').click()
  await button(modal(page), '退出登录').click()
  await button(page, '使用通行密钥登录').waitFor()
  assert(await page.evaluate(() => !sessionStorage.getItem('agentdrome.token')))
}

async function legacy(page, host) {
  const { web } = JSON.parse(readFileSync(join(host.state, 'endpoint.json'), 'utf8'))
  await page.goto(host.origin + '/#token=' + web)
  await button(page, '登录与权限').click()
  await modal(page).getByText(/普通浏览器连接/).waitFor()
  assert.equal(await button(modal(page), '再次验证').count(), 0)
  await button(modal(page), '关闭').click()
  await page.goto(host.origin + '/#settings')
  await page.getByLabel('设备名称', { exact: true }).fill('Legacy browser')
  await button(page, '记住此浏览器').click()
  await button(page.getByRole('dialog'), '确认执行').click()
  await page.getByText('已记住此浏览器', { exact: true }).waitFor()
  await page.reload()
  await button(page, '登录与权限').click()
  await modal(page).getByText(/普通浏览器连接/).waitFor()
  assert.equal(await button(modal(page), '再次验证').count(), 0)
  assert(await page.evaluate(() => !sessionStorage.getItem('agentdrome.token') &&
    localStorage.getItem('agentdrome.device')?.startsWith('device.')))
}

function inspect(host, bootstrap) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const accounts = db.prepare("SELECT v FROM kv WHERE k = 'console.identity.v1'").all()
    assert.equal(accounts.length, 1)
    const account = JSON.parse(accounts[0].v)
    assert.equal(account.devices.length, 1)
    assert.equal(account.devices[0].label, 'Laptop')
    const audit = db.prepare('SELECT entry FROM audit ORDER BY seq').all()
      .map(row => JSON.parse(row.entry)).filter(row => row.capability.startsWith('identity.'))
    const entries = type => audit.filter(row => row.capability === 'identity.' + type && row.status === 'ok')
    for (const type of ['register', 'add', 'revoke']) assert.equal(entries(type).length, 1, type)
    for (const type of ['reauthenticate', 'login', 'logout']) assert(entries(type).length >= 1, type)
    const serialized = JSON.stringify(audit)
    for (const secret of [bootstrap, 'Laptop', 'Spare', account.name, 'admin.', 'ad_admin_', 'clientDataJSON']) {
      assert(!serialized.includes(secret), 'Unexpected credential or profile in audit')
    }
  } finally {
    db.close()
  }
}

async function exercise(browser) {
  const host = await createHost()
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  const failures = []
  try {
    const page = await context.newPage()
    page.setDefaultTimeout(10_000)
    page.on('pageerror', error => errors.push(error.name))
    page.on('response', response => {
      if (response.url().endsWith('/identity') && !response.ok()) failures.push(response.status())
    })
    const authenticator = await virtualAuthenticator(page)

    step('Loopback, private bootstrap and first registration')
    const file = join(host.state, 'bootstrap.txt')
    assert.equal(statSync(file).mode & 0o077, 0)
    const bootstrap = readFileSync(file, 'utf8').trim()
    await page.goto('http://127.0.0.1:' + host.port + '/?bootstrap=not-a-code#overview')
    const link = page.getByRole('link', { name: '前往本机管理员登录' })
    assert.equal(await link.getAttribute('href'), host.origin + '/')
    await link.click()
    await page.getByLabel('一次性引导码').fill('0'.repeat(64))
    await page.getByLabel('管理员名称').fill('Test administrator')
    await page.getByLabel('通行密钥名称').fill('Laptop')
    await button(page, '登记管理员并登录').click()
    await page.getByRole('alert').waitFor()
    assert.deepEqual(failures.splice(0), [403])
    await page.setViewportSize({ width: 360, height: 800 })
    await dimensions(page)
    await registerAdmin(page, host, { label: 'Laptop' })
    assert(!existsSync(file), 'Bootstrap must be consumed')
    await dimensions(page)
    assert(await page.evaluate(() =>
      sessionStorage.getItem('agentdrome.token')?.startsWith('admin.') &&
      !localStorage.getItem('agentdrome.token') && !document.cookie.includes('ad_admin_') &&
      !document.body.textContent.includes('admin.') && !location.href.includes('token=')))
    assert((await context.cookies()).some(cookie => cookie.name.startsWith('ad_admin_') &&
      cookie.httpOnly && cookie.sameSite === 'Strict'))
    await page.reload()
    await button(page, '登录与权限').click()
    await modal(page).getByText('Test administrator · 管理员').waitFor()
    await modal(page).getByText(/管理通行密钥/).waitFor()
    await modal(page).getByLabel('新通行密钥名称').fill('Spare')
    assert(await button(modal(page), '添加密钥').isDisabled())
    await dimensions(page)
    await button(modal(page), '关闭').click()
    await page.setViewportSize({ width: 1366, height: 900 })

    step('Explicit verification, add a security key, cancel and confirm revocation')
    await reauthenticate(page)
    await button(page, '登录与权限').click()
    await modal(page).getByText(/再次验证有效至/).waitFor()
    await authenticator.primary.present(false)
    const spare = await authenticator.add()
    await modal(page).getByLabel('新通行密钥名称').fill('Spare')
    await button(modal(page), '添加密钥').click()
    await modal(page).getByText('已登记新通行密钥。').waitFor()
    await button(modal(page), '撤销 Spare').click()
    await button(modal(page), '取消').click()
    await button(modal(page), '撤销 Spare').click()
    await button(modal(page), '确认撤销').click()
    await modal(page).getByText('已撤销该通行密钥。').waitFor()
    assert.equal(await button(modal(page), '撤销 Spare').count(), 0)
    assert.equal(await button(modal(page), '撤销 Laptop').count(), 0)
    await spare.remove()
    await authenticator.primary.present(true)
    await button(modal(page), '关闭').click()

    step('Logout, sign in again, restart the host, retain keys and discard sessions')
    await logout(page)
    await loginAdmin(page)
    await button(page, '登录与权限').click()
    await modal(page).getByText('敏感操作需要再次验证').waitFor()
    await button(modal(page), '关闭').click()
    await host.restart()
    assert(!existsSync(file), 'Restart must not issue another bootstrap')
    await page.reload()
    await loginAdmin(page)
    await reauthenticate(page)
    assert.deepEqual(failures, [])

    step('A fresh tab, old link and remembered browser do not inherit the administrator')
    const ordinary = await context.newPage()
    ordinary.setDefaultTimeout(10_000)
    await ordinary.goto(host.origin)
    await button(ordinary, '使用通行密钥登录').waitFor()
    assert.equal(await button(ordinary, '登录与权限').count(), 0)
    await legacy(ordinary, host)
    await ordinary.close()
    await page.bringToFront()
    await page.reload()
    await button(page, '登录与权限').click()
    await modal(page).getByText('Test administrator · 管理员').waitFor()
    await button(modal(page), '关闭').click()
    await page.goto(host.origin + '/#settings')
    await page.getByText(/当前使用通行密钥登录/).waitFor()
    assert.equal(await button(page, '记住此浏览器').count(), 0)
    await page.getByRole('row').filter({ hasText: 'Legacy browser' }).getByRole('button', { name: '撤销' }).click()
    await button(page.getByRole('dialog'), '确认执行').click()
    await page.getByText('已撤销登录授权。').waitFor()
    await logout(page)
    await authenticator.close()
    inspect(host, bootstrap)
    assert.deepEqual(errors, [])
    assert.deepEqual(failures, [])
  } catch (error) {
    console.error('Identity response statuses', failures.join(','), 'Browser errors', errors.join(','))
    throw error
  } finally {
    await context.close()
    await host.close()
  }
}

async function independentHosts(browser) {
  const context = await browser.newContext({ serviceWorkers: 'block' })
  const hosts = []
  try {
    const page = await context.newPage()
    page.setDefaultTimeout(10_000)
    await virtualAuthenticator(page)
    for (const [role, name] of [['hub', 'Hub'], ['node', 'East'], ['node', 'West']]) {
      const host = await createHost({ role, name })
      hosts.push({ host, name })
      await registerAdmin(page, host, { name, label: name + ' key' })
    }
    for (const { host, name } of hosts) {
      await page.goto(host.origin)
      await button(page, '登录与权限').click()
      await modal(page).getByText(name + ' · 管理员').waitFor()
      await modal(page).getByText(name + ' key').waitFor()
      await button(modal(page), '关闭').click()
      await reauthenticate(page)
    }
  } finally {
    await context.close()
    await Promise.all(hosts.map(({ host }) => host.close()))
  }
}

const browser = await chromium.launch({
  headless: true, args: ['--no-proxy-server'],
})
try {
  await exercise(browser)
  step('One browser, three independent loopback origins')
  await independentHosts(browser)
  step('Configured HTTPS origin and lost cookie')
  await verifyHttps(browser)
  step('PASS')
} finally {
  await browser.close()
}
