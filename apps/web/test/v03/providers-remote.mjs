// Enroll two clean nodes with distinct grants. The hub selects the target,
// starts its interactive client, and loses the grant while that client is live.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { bindLogin, installLogins } from './login-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole, review,
  selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import {
  connectInstance, createInstance, instance, observations, openInstances, sendText,
} from './instances-fixture.mjs'
import { addCredential, addProvider, client, enableProxy, openProviders, upstream } from './providers-fixture.mjs'

const step = text => console.log('W08 remote · ' + text)
const scopes = [
  'providers.read:codex', 'providers.credentials:codex', 'providers.catalog:codex', 'providers.configure:codex',
  'providers.callers:codex', 'providers.start', 'login.read:codex', 'login.manage:codex',
  'instances.read', 'instances.manage', 'instances.control', 'instances.output', 'instances.interact',
]
const label = '分机单次启动'
const caller = 'remote-budget'

function checkPersistence({ host }, target, credential) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const disk = JSON.stringify({
      audit: db.prepare('SELECT entry FROM audit').all(), state: db.prepare('SELECT v FROM kv').all(),
    })
    for (const secret of [credential, 'private-fixture-token', 'adp-', 'private-remote-message']) {
      assert(!disk.includes(secret), 'Credential or turn content reached persistent host data')
    }
    assert.equal(existsSync(join(host.state, 'data/accounts/vault.key')), target)
    assert.equal(existsSync(join(host.state, 'data/proxy/routes.sqlite3')), target)
    if (!target) assert.deepEqual(observations(host), [])
  } finally {
    db.close()
  }
}

async function start(page, target) {
  await bindLogin(page, target.host, '远程受管账号')
  await createInstance(page, label)
  const panel = await openProviders(page, '路由与启动')
  await button(panel, '新增调用方').click()
  await panel.getByLabel('调用方 ID').fill(caller)
  await panel.getByLabel('每日尝试次数').fill('2')
  await button(panel, '预览调用限额').click()
  await review(page, { expected: [caller, target.name] })
  await panel.getByText(caller + ' · 修订 1 · 可用').waitFor()
  await panel.getByRole('combobox', { name: '交互式实例', exact: true }).selectOption({ index: 1 })
  const budget = panel.getByRole('combobox', { name: '本次调用方', exact: true })
  assert.equal(await budget.getByRole('option').count(), 2, 'Remote grants cannot select an unmetered launch')
  assert(await button(panel, '按次代理启动').isDisabled())
  await budget.selectOption(caller)
  await button(panel, '按次代理启动').click()
  await review(page, { expected: [label, target.name, caller, 'providers.start'] })
  await panel.getByText(/代理进程运行中/).waitFor()
  const run = observations(target.host).find(row => row.event === 'spawn')
  assert(run?.provider === 'agentdrome_proxy' && run.model === 'proxy-model')
  return run
}

async function configure(page, details) {
  const panel = await openProviders(page)
  await addCredential(page, { ...details, credential: 'temporary-synthetic-value' })
  await addProvider(page, details)
  await button(panel, '重新提供密钥').click()
  const form = panel.getByRole('form', { name: '登记目标 API 账号' })
  assert(await form.getByLabel('上游地址').isDisabled())
  if (await button(form, '验证后输入密钥').isVisible()) await button(form, '验证后输入密钥').click()
  const password = form.getByLabel('API 密钥', { exact: true })
  assert.equal(await password.inputValue(), '')
  await password.fill(details.credential)
  await button(form, '预览账号登记').click()
  await review(page, { expected: [details.name, details.endpoint, 'providers.credentials'], privateText: details.credential })
  await panel.getByText(details.name + ' 凭据 · API 账号 · 修订 2 · 已登记').waitFor()
  await enableProxy(page, details)
  await panel.getByText(/账号修订 2/).waitFor()
  await closeManagement(page)
}

async function revoke(page, target, server, run) {
  await openInstances(page)
  await connectInstance(page, label)
  await sendText(page, label, 'private-remote-message')
  await instance(page, label).getByText('模拟上游已完成').waitFor()
  assert.deepEqual(server.calls, [
    { method: 'POST', path: '/v1/responses', model: 'proxy-model', authorized: true },
  ])
  step('Revoke only proxy launch permission on the target; the running child must stop sending')
  await openPairing(target.page)
  await selectPermission(target.page, 'providers.start', false)
  await button(management(target.page), '预览委托变更').click()
  await review(target.page, { expected: ['providers.read'] })
  await closeManagement(target.page)
  await page.bringToFront()
  // The supervisor checks the lease even when there are no more turns.
  await button(instance(page, label), '启动').waitFor()
  assert(!existsSync('/proc/' + run.pid), 'A process retained its revoked lease')
  assert(!existsSync(run.home), 'A revoked profile survived its process')
  await closeManagement(page)
  await openProviders(page, '路由与启动')
  await management(page).getByText(/需要同时授权查看实例/).waitFor()
  assert.equal(await button(management(page), '按次代理启动').count(), 0)
  assert.equal(server.calls.length, 1)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const server = await upstream()
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  await context.route('**/*', route => {
    if (new URL(route.request().url()).hostname === 'localhost') return route.continue()
    errors.push('unexpected external browser request')
    return route.abort()
  })
  for (const [role, name] of [['hub', 'Central'], ['node', 'Target'], ['node', 'Readonly']]) {
    const machine = await prepareConsole(context, { role, name })
    machines.push(machine)
    installLogins(machine.host, { codexFallback: client })
  }
  const [hub, target, other] = machines
  const { page } = hub
  step('Pair fresh consoles and check read-only controls and no implicit network request')
  await pairConsoles(hub, target, scopes)
  await pairConsoles(hub, other, ['providers.read:codex'])
  await switchTarget(page, other.name)
  const panel = await openProviders(page)
  await panel.getByText('暂无本机 API 供应商').waitFor()
  assert(await button(panel, '添加 API 账号').isDisabled())
  assert(await button(panel, '新增供应商').isDisabled())
  await button(panel, '路由与启动').click()
  await panel.getByText('当前只能查看代理设置。').waitFor()
  await management(page).getByLabel('目标应用').selectOption('agy')
  await management(page).getByText(/未获目标授权查看/).waitFor()
  assert.equal(await button(management(page), '添加 API 账号').count(), 0)
  step('Enroll a new credential and configure the designated node without giving the hub a stored key')
  await switchTarget(page, target.name)
  const details = { name: '远程上游', model: 'proxy-model', credential: server.credential, endpoint: server.endpoint }
  await configure(page, details)
  await openProviders(page)
  const card = panel.getByRole('article', { name: details.name, exact: true })
  assert(await button(card, '检查连通性').isDisabled())
  assert(await button(card, '联网刷新模型').isDisabled())
  await button(card, '修改供应商与模型').click()
  assert(await panel.getByLabel('上游地址').isDisabled())
  await closeManagement(page)
  const run = await start(page, target)
  assert.deepEqual(server.calls, [])
  await revoke(page, target, server, run)
  for (const machine of machines) checkPersistence(machine, machine === target, server.credential)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.all(machines.map(machine => machine.close()))
  await browser.close()
  await server.close()
}
