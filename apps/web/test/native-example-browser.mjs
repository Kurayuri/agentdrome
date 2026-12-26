// Opt-in only. Build the sample distribution with scripts/check-native-example,
// then build apps/web and run npm run test:browser:native-example.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright'

const web = resolve(import.meta.dirname, '..')
const dist = process.env.AGENTDROME_TEST_WEB || join(web, 'dist')
const exe = resolve(process.env.AGENTDROME_TEST_BIN || join(web, '../../target/native-example/debug/agentdrome'))
const example = join(dirname(exe), 'examples/agentdrome-native-example')
assert(existsSync(example) && existsSync(join(dist, 'index.html')), 'Build the native example and web bundle first')

const app = 'demo-cli'
const plugin = 'native-example'
const root = mkdtempSync(join(tmpdir(), 'agentdrome-example-web-'))
const state = join(root, 'state')
const initial = join(root, 'default')
const project = join(root, 'project one')
const program = join(root, app)
const calls = join(root, 'starts')
const env = {
  PATH: '/usr/bin:/bin', LANG: 'C.UTF-8', HOME: root, TMPDIR: root,
  AGENTDROME_HOME: state, AGENTDROME_DEMO_BIN: program, AGENTDROME_DEMO_HOME: initial,
  AGENTDROME_CODEX_HOME: join(root, '.codex'), AGENTDROME_AGY_HOME: join(root, '.gemini'),
  AGENTDROME_CODEX_BIN: join(root, 'missing-codex'), AGENTDROME_AGY_BIN: join(root, 'missing-agy'),
}
const run = (...args) => execFileSync(exe, ['--home', state, '--json', ...args], {
  env, cwd: root, stdio: 'pipe', encoding: 'utf8', timeout: 30000,
}).trim()
const json = (...args) => JSON.parse(run(...args))
const get = (operation) => json('invoke', operation, '--app', app).result
let browser
let server
let step = 'start'

function prepare() {
  for (const dir of [project, initial]) mkdirSync(dir, { mode: 0o700 })
  writeFileSync(program, [
    '#!/usr/bin/python3 -I',
    'import json, os, sys, uuid',
    'from pathlib import Path',
    'root = Path(__file__).resolve().parent',
    'home = Path(os.environ["DEMO_HOME"])',
    'assert home.is_relative_to(root) and home.resolve(strict=True) == home',
    'with (root / "starts").open("a") as stream: print("start", file=stream)',
    'if sys.argv[1:] == ["login"]:',
    '    identity = str(uuid.UUID(os.environ["TEST_ACCOUNT_ID"]))',
    '    fd = os.open(home / "identity.json", os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o600)',
    '    with os.fdopen(fd, "w") as stream: json.dump({"account_id": identity}, stream)',
    'print(json.dumps({"args": sys.argv[1:], "cwd": os.getcwd(), "home": str(home)}))',
  ].join('\n'), { mode: 0o700 })
  json('init', '--name', 'Example', '--role', 'standalone')
  const installed = json('plugin', 'install', example, '--trust')
  assert.equal(installed.manifest.id, plugin)
  assert.equal(installed.enabled, false)
  json('plugin', 'authorize', plugin, '--allow', 'account.get', '--allow', 'account.list', '--allow', 'provider.get', '--apply')
  json('plugin', 'enable', plugin, '--apply')
}

async function verify() {
  step = 'loopback service'
  server = spawn(exe, ['--home', state, 'serve', '--port', '0', '--web-dir', dist], {
    env, cwd: root, stdio: 'ignore',
  })
  const deadline = Date.now() + 20000
  while (!existsSync(join(state, 'endpoint.json'))) {
    assert(server.exitCode === null && Date.now() < deadline, 'Local service unavailable')
    await delay(100)
  }
  const link = run('ui')
  const origin = new URL(link).origin
  assert.equal(new URL(link).hostname, '127.0.0.1')
  browser = await chromium.launch({ args: ['--no-proxy-server'], headless: true })
  const page = await browser.newPage({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  const invocations = []
  page.on('pageerror', (error) => errors.push(error.message))
  page.on('request', (req) => {
    if (req.url() !== origin + '/api/v1/invoke') return
    const input = req.postDataJSON()
    if (input.app === app) invocations.push([input.capability, input.expected_plugin])
  })
  await page.route('**/*', (route) =>
    new URL(route.request().url()).origin === origin ? route.continue() : route.abort())
  page.setDefaultTimeout(10000)
  const nav = (name) => page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
  const button = (name, scope = page) => scope.getByRole('button', { name, exact: true })
  const modal = page.getByRole('dialog')
  const field = (name) => modal.locator('[name="' + name + '"]')
  const close = () => button('关闭窗口', modal).click()
  async function preview() {
    await button('预览操作', modal).click()
    await button('确认执行', modal).waitFor()
  }
  async function confirm() {
    await button('确认执行', modal).click()
    await modal.getByText('操作已完成', { exact: true }).waitFor()
    await close()
  }

  await page.goto(link)
  step = 'registered capabilities'
  await nav('节点管理')
  const matrix = page.getByRole('region', { name: '应用能力' })
  const capabilities = matrix.getByRole('row').filter({ hasText: app })
  await capabilities.getByText(/受管 CLI/).waitFor()
  assert.equal(await capabilities.getByText('不可用', { exact: true }).count(), 2)
  await capabilities.getByText(/保存、启用已有配置/).waitFor()
  await nav('账号与供应商')
  step = 'register local native account'
  await button('添加账号').click()
  await field('name').fill('Example identity')
  await field('app').selectOption(app)
  assert.deepEqual(await field('kind').locator('option').evaluateAll((list) => list.map((o) => o.value).filter(Boolean)), ['native'])
  assert.equal(await field('custody').inputValue(), 'local')
  assert.equal(await field('api_key').count(), 0)
  await preview()
  assert.equal(json('invoke', 'account.list').result.accounts.length, 0)
  await confirm()
  const [account] = json('invoke', 'account.list').result.accounts
  assert.equal(account.app, app)
  const launch = "agentdrome --home '" + state + "' launch " + app

  step = 'managed login guide and identity check'
  await button('登录指引', page.getByRole('row').filter({ hasText: account.id })).click()
  await button('查询', modal).click()
  await modal.getByText(launch + ' --account ' + account.id + ' -- login', { exact: true }).waitFor()
  assert(!existsSync(calls), 'The console must not launch the client')
  // Invoke the fixed host command explicitly, never execute displayed text.
  function login(id) {
    env.TEST_ACCOUNT_ID = id
    const result = json('launch', app, '--account', account.id, '--', 'login')
    delete env.TEST_ACCOUNT_ID
    assert.deepEqual(result.args, ['login'])
    assert.notEqual(result.home, initial)
    return result.home
  }
  login('00000000-0000-4000-8000-000000000001')
  await button('我已完成，核实登录', modal).click()
  await modal.getByText('登录状态不一致', { exact: true }).waitFor()
  assert.equal(await modal.getByText('已验证', { exact: true }).count(), 0)
  const profile = login(account.id)
  await button('再次核实登录', modal).click()
  await modal.getByText('已验证', { exact: true }).waitFor()
  await close()

  step = 'create and activate a native provider'
  await button('添加供应商').click()
  await field('name').fill('Example provider')
  await field('app').selectOption(app)
  await field('account_id').selectOption(account.id)
  assert.equal(await field('protocol').inputValue(), 'native')
  assert.equal(await field('base_url').count(), 0)
  assert.equal(await field('balance_method').count(), 0)
  await field('model').fill('provider-model')
  await preview()
  assert.equal(json('invoke', 'provider.list').result.providers.length, 0)
  await confirm()
  const [provider] = json('invoke', 'provider.list').result.providers
  const entry = page.getByRole('row').filter({ hasText: 'Example provider' })
  await button('启用', entry).click()
  await preview()
  await modal.getByText(launch, { exact: true }).waitFor()
  assert.equal(get('provider.selection').active, null)
  await confirm()
  assert.equal(get('provider.selection').active.provider_id, provider.id)
  assert.deepEqual(json('launch', app), { args: ['--model', 'provider-model'], cwd: root, home: profile })

  step = 'configure and explicitly launch one managed instance'
  await page.getByLabel('受管应用').selectOption(app)
  await button('受管实例').click()
  await button('添加实例').click()
  await field('name').fill('Local example')
  await field('account_id').selectOption(account.id)
  await field('project').fill(project)
  await field('args').fill('--model, instance-model')
  await preview()
  assert.equal(get('instance.list').instances.length, 0)
  await confirm()
  const [instance] = get('instance.list').instances
  await page.getByText(launch + ' --instance ' + instance.id, { exact: true }).waitFor()
  assert.deepEqual(json('launch', app, '--instance', instance.id), {
    args: ['--model', 'instance-model'], cwd: project, home: profile,
  })
  assert.equal(get('provider.selection').active.provider_id, provider.id)
  assert.equal(readFileSync(calls, 'utf8').trim().split('\n').length, 4)
  for (const id of ['account.status', 'account.login', 'account.verify', 'provider.activate', 'instance.list', 'instance.save']) {
    assert(invocations.some(([name]) => name === id), 'Missing native operation ' + id)
  }
  assert(invocations.every(([, implementation]) => implementation === plugin), 'Unpinned native adapter call')
  assert.deepEqual(errors, [])
}

try {
  prepare()
  await verify()
  console.log('Passed native adapter browser checks.')
} catch (error) {
  console.error('Failed during ' + step + '\n' + String(error.message).replace(/#token=\S+/g, '#token=…').slice(0, 800))
  process.exitCode = 1
} finally {
  await browser?.close()
  if (server && server.exitCode === null && server.signalCode === null) {
    const exit = once(server, 'exit')
    server.kill('SIGTERM')
    const timeout = setTimeout(() => server.kill('SIGKILL'), 3000)
    try { await exit } finally { clearTimeout(timeout) }
  }
  rmSync(root, { recursive: true, force: true })
}
