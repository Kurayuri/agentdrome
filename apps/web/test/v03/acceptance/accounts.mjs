// Visible catalog actions on the already paired hub. Synthetic source
// snapshots and independent postcondition checks never change app state.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { button } from '../identity-fixture.mjs'
import { calls } from '../login-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { accounts, loginSelections, openCatalog, snapshot, upload, verifyReceived } from './accounts-fixture.mjs'
import { state } from './evidence.mjs'
import { nativeClient, prepareNative, native } from './accounts-native.mjs'
import { projects } from './accounts-projects.mjs'
import { limits, simulation } from './accounts-limits.mjs'
import { demoGrants, exercise, topology } from './accounts-demo.mjs'

export const grants = ['accounts.read', 'accounts.edit', 'accounts.check', 'accounts.remove', 'catalog.import',
  'projects.read', 'projects.edit', 'projects.shared', 'projects.content', 'projects.apply',
  'native.read', 'native.inspect', 'native.control', 'native.align', 'native.network', 'native.install',
  'providers.exchange', 'providers.activate', ...demoGrants]

export function installation(ctx) { ctx.nativeClient = nativeClient }
export const prepare = prepareNative

async function directory(ctx) {
  const { page, host, target, evidence } = ctx
  const source = 'W16 导入账号'
  const replacement = 'W16 已整理'
  const initialLogins = calls(host)
  const selections = loginSelections(host)
  if (ctx.development) {
    const login = accounts(host).find(row => row.name === 'W16 开发账号')
    assert(login && selections.some(s => s.k.endsWith('.codex') && s.selected === login.id && s.revision > 0))
  }
  const file = snapshot(host, 'auth-hub', `
    CREATE TABLE accounts(id TEXT PRIMARY KEY, provider TEXT, enabled INTEGER, label TEXT);
    INSERT INTO accounts VALUES('synthetic-id','codex',1,'W16 导入账号');
    INSERT INTO accounts VALUES('other-app','agy',1,'W16 其他应用');
  `)
  const panel = await openCatalog(page)
  await upload(ctx, panel, file, 'auth-hub')
  const imported = accounts(host).find(row => row.name === source)
  assert(imported && imported.kind === 'native' && imported.status === 'login_required')
  assert(!accounts(host).some(row => row.name === 'W16 其他应用'))
  await button(panel, '账号目录').click()
  const card = name => panel.getByRole('article', { name, exact: true })
  await button(card(source), '编辑资料').click()
  await card(source).getByLabel('账号名称').fill(replacement)
  await card(source).getByLabel('账号分组').fill('研发')
  await card(source).getByLabel('账号标签（逗号分隔）').fill('测试, 迁入')
  await button(card(source), '预演资料变更').click()
  await review(page, { expected: [target.name, 'accounts.edit', source, replacement, '研发'] })
  await card(replacement).getByText(/研发/).waitFor()
  const rows = accounts(host)
  const updated = rows.find(row => row.id === imported.id)
  assert.equal(updated.revision, imported.revision + 1)
  assert.deepEqual(updated.tags.sort(), ['测试', '迁入'].sort())
  await card(replacement).getByRole('checkbox').check()
  if (ctx.development) await card('W16 开发账号').getByRole('checkbox').check()
  await button(panel, '批量检查').click()
  await panel.getByText(/批量检查完成 · 未切换账号/).waitFor()
  assert.deepEqual(loginSelections(host), selections, 'Check changed the login selection or revision')
  await button(panel, '获取选择建议').click()
  await panel.getByText(/建议已生成 .*未切换账号/).waitFor()
  assert.deepEqual(loginSelections(host), selections, 'Suggestion changed the login selection or revision')
  assert.deepEqual(calls(host), initialLogins, 'Account checks must not start any login')
  assert.deepEqual(accounts(host), rows, 'Account checks must not change persisted metadata')
  if (ctx.development) {
    const response = page.waitForResponse(res => res.url().endsWith('/api/v1/management') &&
      res.request().postDataJSON().command?.action === 'accounts.remove')
    await button(card('W16 开发账号'), '移除登记').click()
    assert(!(await response).ok(), 'An instance still refers to this account')
    assert.deepEqual(accounts(host), rows)
  }
  await button(card(replacement), '移除登记').click()
  await review(page, { expected: [target.name, 'accounts.remove', replacement] })
  await card(replacement).waitFor({ state: 'hidden' })
  assert(!accounts(host).some(row => row.id === imported.id))
  evidence('B03', '账号迁入、资料更新、检查建议和删除', '分块传输后仅迁入所选应用，标签分组与修订已回读。检查与建议后，账号资料、登录选择及修订均未变，未唤起登录，单独确认移除')
  await closeManagement(page)
}

async function assignments(ctx) {
  const { page, target, hub, evidence } = ctx
  await ctx.go(hub)
  const panel = await openCatalog(page)
  const name = 'W16 中心账号'
  const provider = 'W16 中心路由'
  const key = 'mock-key-' + randomUUID()
  await button(panel, '中心分配').click()
  await panel.getByLabel('托管账号名称').fill(name)
  await panel.getByLabel('托管密钥').fill(key)
  await button(panel, '登记托管账号').click()
  await review(page, { expected: [hub.name, 'assignments.manage', name], privateText: key })
  const card = panel.getByRole('article', { name, exact: true })
  await card.getByText('未分配节点').waitFor()
  await panel.getByLabel('使用托管账号').selectOption({ label: name })
  await panel.getByLabel('中心供应商名称').fill(provider)
  await panel.getByLabel('上游地址').fill(ctx.development?.endpoint ?? 'http://127.0.0.1:1/v1')
  await panel.getByLabel('上游模型').fill('proxy-model')
  await button(panel, '登记中心供应商').click()
  await review(page, { expected: [hub.name, 'assignments.manage', provider], privateText: key })
  await card.getByText(/W16 中心路由/).waitFor()
  async function choose() {
    await card.getByRole('checkbox').check()
    await panel.getByRole('checkbox', { name: new RegExp(target.name) }).check()
  }
  await choose()
  const local = new Date(Date.now() + 3600000)
  await panel.getByLabel(/授权到期时间/).fill(new Date(local.getTime() - local.getTimezoneOffset() * 60000).toISOString().slice(0, 16))
  await button(panel, '预演授予或续期').click()
  await review(page, { expected: [hub.name, name, provider], privateText: key })
  await card.getByText(/即将到期/).waitFor()
  const received = await verifyReceived(ctx, provider, true)
  const assigned = () => accounts(hub.host).find(item => item.name === name)
  const record = assigned()
  const id = state(target, 'identity').id
  assert.deepEqual(record.nodes, [id])
  assert.equal(record.expiry[id], Math.floor(local.getTime() / 60000) * 60)
  assert.equal(received.account_id, record.id)
  // The anonymous graph deliberately requires at least one active link.
  await topology(ctx, [record.id, received.id, id])
  await openCatalog(page)
  await button(panel, '中心分配').click()
  await choose()
  await button(panel, '预演撤回').click()
  await review(page, { expected: [hub.name, name], privateText: key })
  await card.getByText('未分配节点').waitFor()
  await button(card, '授权记录').click()
  await card.getByText(/ · 授予 · /).waitFor()
  await card.getByText(/ · 撤回 · /).waitFor()
  await verifyReceived(ctx, provider, false)
  assert.deepEqual(assigned().nodes, [])
  assert.equal(assigned().expiry?.[id], undefined)
  assert(!(await panel.innerText()).includes(key))
  evidence('B04', '限时分配和撤回中心授权', '拓扑与历史匹配真实授权变更。甲收到中心路由并在撤回后清除，乙始终没有此路由', hub)
  await closeManagement(page)
  await ctx.go()
}

export async function run(ctx) {
  await directory(ctx)
  await assignments(ctx)
  await exercise(ctx)
  await projects(ctx)
  await native(ctx)
  if (ctx.development) await limits(ctx)
  await simulation(ctx)
}
