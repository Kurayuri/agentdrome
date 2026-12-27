// The enrolled hub configures just one target. The mock client, process table
// and vault/attempt databases are observers independent of the Web receipts.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readlinkSync } from 'node:fs'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { account, calls, chooseLogin, createLogin, installLogins, mode, openLogin, startDevice } from '../login-fixture.mjs'
import {
  connectInstance, createInstance, instance, observations, openInstances, sendText, startInstance, stopInstance,
} from '../instances-fixture.mjs'
import { client, configureProvider, openProviders, upstream } from '../providers-fixture.mjs'
import { inspect, state } from './evidence.mjs'

export const grants = [
  'login.read', 'login.manage', 'instances.read', 'instances.manage', 'instances.control', 'instances.output',
  'instances.interact', 'providers.read', 'providers.credentials', 'providers.catalog', 'providers.network',
  'providers.configure', 'providers.callers', 'providers.start',
]
export const otherGrants = ['providers.read']
const ordinary = 'ordinary-model'
const prompt = 'private-example-request'

export async function prepare(ctx) {
  const server = await upstream()
  ctx.cleanup(() => server.close())
  installLogins(ctx.host, { codexFallback: (ctx.nativeClient ?? '') + client })
  ctx.development = {
    name: 'W16 上游', model: 'proxy-model', label: 'W16 编程实例', caller: 'w16-limit',
    server, credential: server.credential, endpoint: server.endpoint,
  }
}

async function authorization(ctx) {
  const { page, target, development } = ctx
  const panel = await openProviders(page, '路由与启动')
  await button(panel, '新增调用方').click()
  await panel.getByLabel('调用方 ID').fill(development.caller)
  await panel.getByLabel('每日尝试次数').fill('30')
  await button(panel, '预览调用限额').click()
  await review(page, { expected: [target.name, development.caller, development.model, 'providers.callers'] })
  await panel.getByText(development.caller + ' · 修订 1 · 可用').waitFor()
}

async function login({ page, host, other, evidence }) {
  const label = 'W16 开发账号'
  await openLogin(page)
  const panel = management(page)
  await button(panel, 'Codex').click()
  await createLogin(page, label)
  await button(account(page, label), '设备码登录').click()
  await review(page, { expected: [label], cancel: true })
  const count = name => calls(host).filter(method => method === 'account/login/' + name).length
  assert.equal(count('start'), 0)
  await startDevice(page, label)
  await button(panel, '取消本次登录').click()
  await review(page)
  await panel.getByText(/本次等待已取消/).waitFor()
  assert.equal(count('cancel'), 1)
  await startDevice(page, label)
  mode(host, 'expired')
  await panel.getByText(/本次登录已过期/).waitFor()
  assert.equal(await panel.getByText('TEST-1234', { exact: true }).count(), 0)
  mode(host, 'hold')
  await startDevice(page, label)
  mode(host, 'complete')
  await chooseLogin(page, label)
  assert.equal(count('start'), 3)
  assert.equal(calls(other.host).length, 0)
  await closeManagement(page)
  evidence('B02', '目标单独核准登录、取消、过期后重试并确认工作区', '取消预演未启动设备码流程，首次等待可取消，第二次过期清除设备码，第三次合成登录成功，乙未发起登录')
}

async function lifecycle({ page, target, host, evidence }) {
  const temporary = 'W16 临时实例'
  const stored = () => Object.keys(state(target, 'management.instances.v1').rows)
  const before = stored()
  const events = observations(host)
  await createInstance(page, temporary, { mode: 'background' })
  assert.equal(stored().length, before.length + 1)
  const row = instance(page, temporary)
  await button(row, '删除').click()
  await review(page, { expected: [temporary, 'instances.manage'] })
  await row.waitFor({ state: 'hidden' })
  assert.deepEqual(stored(), before)
  assert.deepEqual(observations(host), events)
  evidence('B06', '删除指定的已停止实例', '创建及删除临时定义未启动进程，原交互实例标识保留')
}

export async function reconfirm({ page, development }) {
  const panel = await openProviders(page, '路由与启动')
  await button(panel, '预览更新路由').click()
  await review(page, { expected: [development.model, development.endpoint, 'providers.configure'] })
  await panel.getByText('代理已就绪 · ' + development.model, { exact: true }).waitFor()
  await closeManagement(page)
}

function processRecord({ host, development }, proxied) {
  const run = observations(host).filter(event => event.event === 'spawn').at(-1)
  assert.equal(run.provider, proxied ? 'agentdrome_proxy' : 'openai')
  assert.equal(run.model, proxied ? development.model : ordinary)
  assert.equal(readlinkSync('/proc/' + run.pid + '/cwd'), run.cwd)
  assert(run.cwd.startsWith(join(host.state, 'workspaces') + '/') && run.cwd.endsWith('/default'))
  assert.equal(existsSync(join(run.home, 'auth.json')), !proxied)
  const args = readFileSync('/proc/' + run.pid + '/cmdline', 'utf8')
  assert.equal(args.includes('agentdrome_proxy'), proxied)
  assert(!args.includes(development.credential) && !args.includes('adp-') && !args.includes(prompt))
  return run
}

export async function startProxy(ctx) {
  const { page, target, development: { caller, label, endpoint, model } } = ctx
  const panel = await openProviders(page, '路由与启动')
  const box = panel.getByRole('combobox', { name: '交互式实例', exact: true })
  const choice = box.getByRole('option').filter({ hasText: label })
  await choice.waitFor({ state: 'attached' })
  await box.selectOption(await choice.getAttribute('value'))
  const budget = panel.getByRole('combobox', { name: '本次调用方', exact: true })
  assert.equal(await budget.getByRole('option').filter({ hasText: '不使用调用方限额' }).count(), 0)
  await budget.selectOption(caller)
  await button(panel, '按次代理启动').click()
  await review(page, { expected: [target.name, label, model, endpoint, caller, 'providers.start'] })
  await panel.getByText(/代理进程运行中/).waitFor()
  const run = processRecord(ctx, true)
  await openInstances(page)
  await connectInstance(page, label)
  return run
}

async function privacy(ctx) {
  const { page, host, hub, target, other, standalone, development: { credential } } = ctx
  const visible = await page.evaluate(() => JSON.stringify({
    location: location.href, fields: [...document.querySelectorAll('input,textarea')].map(field => field.value),
    text: document.body.innerText, local: { ...localStorage }, session: { ...sessionStorage },
  }))
  assert(!visible.includes(credential) && !visible.includes('adp-'))
  const saved = inspect(host, 'data/accounts/accounts.sqlite3',
    'SELECT public,secret FROM accounts WHERE secret IS NOT NULL')
  assert.equal(saved.length, 1)
  assert(!Buffer.from(saved[0].secret).includes(credential) && !saved[0].public.includes(credential))
  for (const machine of [hub, target, other, standalone]) {
    const durable = JSON.stringify([
      inspect(machine.host, 'host.sqlite3', 'SELECT entry FROM audit'),
      inspect(machine.host, 'host.sqlite3', "SELECT v FROM kv WHERE k LIKE 'management.%'"),
    ])
    for (const token of [credential, prompt, 'adp-', 'private-fixture-token', 'private-instance-diagnostic']) {
      assert(!durable.includes(token), 'Sensitive material present in host state')
    }
    if (machine !== target) {
      assert(!existsSync(join(machine.host.state, 'data/accounts/vault.key')))
      assert.deepEqual(observations(machine.host), [])
    }
  }
}

async function turn(ctx, direct) {
  const { page, host, development: { label, model, server } } = ctx
  const current = await startProxy(ctx)
  assert.equal(direct.cwd, current.cwd)
  assert.notEqual(direct.home, current.home)
  const row = instance(page, label)
  await sendText(page, label, prompt, { cancel: true })
  assert.equal(server.calls.length, 0)
  await sendText(page, label, prompt)
  const reply = row.getByText('模拟上游已完成', { exact: true })
  await reply.waitFor()
  await button(row, '断开连接').click()
  await reply.waitFor({ state: 'hidden' })
  await closeManagement(page)
  await openInstances(page)
  await connectInstance(page, label)
  await reply.waitFor()
  assert.equal(processRecord(ctx, true).pid, current.pid)
  assert.equal(observations(host).filter(row => row.event === 'turn/start').length, 1)
  await stopInstance(page, label)
  assert(!existsSync('/proc/' + current.pid) && !existsSync(current.home))
  assert.deepEqual(server.calls, [{ method: 'POST', path: '/v1/responses', model, authorized: true }])
}

export async function run(ctx) {
  const { page, host, development, evidence, other } = ctx
  const { label, server } = development
  await ctx.go(other)
  const panel = await openProviders(page)
  await panel.getByText('暂无本机 API 供应商').waitFor()
  assert(await button(panel, '添加 API 账号').isDisabled())
  assert(await button(panel, '新增供应商').isDisabled())
  evidence('A06', '乙的供应商目录仅可查看', '未委托登记密钥和保存供应商，两个按钮保持禁用', other)
  await ctx.go()
  await login(ctx)
  await createInstance(page, label, { model: ordinary })
  await configureProvider(page, development)
  await authorization(ctx)
  await openInstances(page)
  await startInstance(page, label)
  const direct = processRecord(ctx, false)
  await stopInstance(page, label)
  evidence('B01', '按目标查看受管状态', '中心显示运行后读到对应子进程及账号目录，停止后未增加模拟请求')
  evidence('B08', '明确登记密钥、模型与供应商后才启用', '核准账号和模型后路由就绪，启动前模拟上游请求为零')
  assert.equal(server.calls.length, 0)
  await turn(ctx, direct)
  evidence('B06', '确认消息一次，断开与重连沿用同一进程', '输出一致，实际进程、工作目录一致，停止后子进程及代理临时目录释放')
  await startInstance(page, label)
  assert.equal(processRecord(ctx, false).home, direct.home)
  await stopInstance(page, label)
  evidence('B11', '代理启动不影响普通启动', '代理前后普通客户端沿用原账号与模型，合成上游只收到单次经授权的 POST')
  await lifecycle(ctx)
  await privacy(ctx)
  evidence('B07', '仅目标保存密钥，页面及进程参数不返回密钥', '甲凭据密文可用，乙、中心和对照机无凭据库，参数和管理审计无敏感值')
  await openProviders(page, '请求路径')
  await panel.getByRole('row').filter({ hasText: '本机代理 → ' + development.name }).filter({ hasText: '成功' }).waitFor()
  const attempts = inspect(host, 'data/proxy/routes.sqlite3',
    "SELECT request_id,attempt_number,outcome FROM attempts WHERE app='codex'")
  assert.equal(attempts.length, 1)
  assert.equal(attempts[0].attempt_number, 1)
  assert.equal(attempts[0].outcome, 'success')
  await panel.getByText(new RegExp(attempts[0].request_id.slice(0, 8))).waitFor()
  assert.equal(server.calls.length, 1)
  evidence('B09', '从中心读取目标的实际代理历史', '页面请求编号和结果匹配目标唯一一条尝试，刷新无额外转发')
  await button(panel, '路由与启动').click()
  await panel.getByText(/今日已尝试 1 \/ 30/).waitFor()
  evidence('B12', '尝试按调用方计数', '目标核准的单一调用方当天用量为一次，取消和重连未计数')
  await closeManagement(page)
}
