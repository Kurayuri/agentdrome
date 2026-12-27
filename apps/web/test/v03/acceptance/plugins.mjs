// The catalog and uploaded programs have different hashes but implement the
// same read capability. Resolve a real conflict on two different UI targets.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { bind, card, catalog, discoveries, inspect, mutate, open, publish, registry, switchPane, upload } from '../plugins-fixture.mjs'
import { reader, results } from './plugin-samples.mjs'
import { suites } from './suites.mjs'

export const grants = ['plugins.read', 'plugins.upload', 'plugins.execute', 'plugins.install', 'plugins.upgrade',
  'plugins.rollback', 'plugins.uninstall', 'plugins.suite', 'plugins.lifecycle', 'plugins.authorize',
  'plugins.bind']
export const otherGrants = ['plugins.read', 'plugins.bind:codex:w16-project']

export function prepare(ctx) {
  ctx.catalogItem = reader('3', 'w16-secondary')
  catalog(ctx.host, ctx.catalogItem)
}

async function diagnosis({ page, host }, text) {
  const before = [discoveries(host), results(host)]
  await switchPane(page, '检查插件')
  const panel = management(page)
  await panel.getByText(/已核对 .* 个插件/).waitFor()
  await panel.getByText(text).first().waitFor()
  assert.deepEqual([discoveries(host), results(host)], before)
  await switchPane(page, '已登记插件')
}

async function install(ctx, item) {
  const { page, host, evidence } = ctx
  const id = item.manifest.id
  await open(page)
  await upload(page, item)
  await inspect(page, item, true)
  assert.deepEqual(discoveries(host), [])
  assert(!registry(host).installed[id])
  await inspect(page, item)
  assert.deepEqual(discoveries(host), [id + ' 1'])
  assert(!registry(host).installed[id])
  await publish(page, item)
  assert.deepEqual(discoveries(host), [id + ' 1'])
  assert.equal(registry(host).installed[id], item.sha256)
  assert(registry(host).disabled.includes(id))
  evidence('C03', '上传与未批准预览不执行，核对摘要后才执行声明查询', '分块上传、取消与发布均未执行程序，核准后仅发生一次声明查询，新登记默认停用')
  await card(page, item).getByText('查看能力版本与范围').click()
  await card(page, item).getByText('fixture.read · v1', { exact: true }).waitFor()
  await card(page, item).getByText(/公开 · 读取 · 应用与实例/).waitFor()
  await card(page, item).getByText(/绑定 无/).waitFor()
  evidence('A05', '管理视图显示目标版本、能力可见性和绑定', '新插件摘要与目标登记一致，fixture.read 为 v1 公开读取，尚未绑定')
  await mutate(page, item, '启用插件')
  await diagnosis(ctx, '依赖未授权 · ' + id)
}

async function alternative(ctx) {
  const { page, host, catalogItem: item, evidence } = ctx
  const id = item.manifest.id
  await switchPane(page, '安装与更新')
  const option = management(page).getByRole('article').filter({ hasText: item.sha256 })
  const expected = [item.sha256, 'test-catalog', id]
  const before = discoveries(host)
  await button(option, '核对目录程序').click()
  await review(page, { expected, cancel: true })
  assert.deepEqual(discoveries(host), before)
  await button(option, '核对目录程序').click()
  await review(page, { expected })
  await publish(page, item)
  assert.equal(registry(host).installed[id], item.sha256)
  assert(registry(host).disabled.includes(id))
  assert.deepEqual(discoveries(host), [...before, id + ' 3'])
  evidence('C02', '目标受信目录按来源和摘要单独核准', '取消未启动目录程序，核准后一次核对，安装后保持停用')
  await mutate(page, item, '启用插件')
  await diagnosis(ctx, /实现冲突 · fixture.read/)
  evidence('C01', '只读检查依赖与冲突并提供修复条件', '未授权依赖和多实现冲突均可发现，两次检查均未增加声明或实际调用')
}

// A public read is deliberately separate from management writes. Its
// callback to provider.references is private and needs an explicit grant.
async function query(ctx, item, app, instance, status, { failure = false } = {}) {
  const { page, host } = ctx
  const { id, version } = item.manifest
  const label = [id, version, app, instance, status].join('_')
  const before = results(host)
  await closeManagement(page)
  await button(page, '刷新').click()
  await button(page, '快速操作').click()
  const dialog = page.getByRole('dialog')
  const scope = (app === 'codex' ? 'Codex' : 'Antigravity') + (instance === 'default' ? '' : ' · ' + instance)
  await dialog.getByRole('searchbox').fill('fixture.read')
  await dialog.getByText(scope + ' · 核对合成插件', { exact: true }).click()
  const reply = page.waitForResponse(response => response.url() === ctx.hub.host.origin + '/api/v1/invoke' &&
    response.request().postDataJSON()?.capability === 'fixture.read')
  await button(dialog, '查询').click()
  const response = await reply
  assert.equal(response.ok(), !failure, 'Unexpected public fixture query result')
  if (failure) {
    await dialog.getByRole('alert').waitFor()
    assert.equal(await dialog.getByText('查询结果', { exact: true }).count(), 0)
    await button(dialog, '取消').click()
  } else {
    await dialog.getByText('查询结果', { exact: true }).waitFor()
    assert((await dialog.innerText()).includes(label))
    await button(dialog, '关闭窗口').click()
  }
  assert.deepEqual(results(host), [...before, label])
  await open(page, '已登记插件')
}

async function authorization(ctx, item) {
  const { page, host, catalogItem: second, evidence } = ctx
  const id = item.manifest.id
  const current = () => registry(host).grants[id] || []
  await bind(page, item, 'codex', 'w16-project')
  await switchPane(page, '已登记插件')
  await bind(page, second, 'agy', 'default')
  await switchPane(page, '已登记插件')
  assert.deepEqual(current(), [])
  const first = result => query(ctx, item, 'codex', 'w16-project', result)
  await first('denied')
  await mutate(page, item, '核准 provider.references')
  await mutate(page, item, '核准 account.get')
  assert.deepEqual(current(), ['account.get', 'provider.references'])
  await first('allowed')
  await mutate(page, item, '撤回 provider.references')
  assert.deepEqual(current(), ['account.get'])
  await first('denied')
  evidence('C08', '私有依赖仅在授权窗口内可调用', '目标真实回调依次拒绝、返回零引用、再次拒绝，另一项授权保持不变')
  await mutate(page, second, '核准 provider.references')
  await query(ctx, second, 'agy', 'default', 'allowed')
  const bindings = registry(host).bindings.filter(row => row.capability === 'fixture.read')
  assert.deepEqual(bindings, [
    { app: 'codex', instance: 'w16-project', plugin: id, capability: 'fixture.read' },
    { app: 'agy', instance: 'default', plugin: second.manifest.id, capability: 'fixture.read' },
  ])
  evidence('C09', '按应用和实例分别绑定同一公开能力，绑定不授予私有回调', 'Codex 指定实例和 Antigravity 默认实例分别执行两个核准程序，回调权限彼此独立')
}

async function version(ctx, item) {
  const { host, page, catalogItem, evidence } = ctx
  const updated = reader('2')
  const id = item.manifest.id
  const bindings = registry(host).bindings
  await switchPane(page, '安装与更新')
  const expanded = reader('2-expanded')
  await upload(page, expanded)
  await inspect(page, expanded)
  const blocked = management(page).getByRole('article', { name: '暂存 ' + id, exact: true })
  await blocked.getByText(/无法登记/).waitFor()
  assert.equal(await button(blocked, '更新插件').count(), 0)
  assert.equal(registry(host).installed[id], item.sha256)
  await button(blocked, '删除暂存').click()
  await review(page, { expected: [expanded.sha256] })
  await blocked.waitFor({ state: 'hidden' })
  await management(page).getByText('暂无文件。已核验的声明会在此显示，安装后插件默认停用。').waitFor()
  await upload(page, updated)
  await inspect(page, updated)
  await management(page).getByText(/当前版本 1 · 更新后需重新授权 account.get/).waitFor()
  await publish(page, updated, true)
  assert.equal(registry(host).installed[id], updated.sha256)
  assert.deepEqual(registry(host).grants[id] || [], [])
  await query(ctx, updated, 'codex', 'w16-project', 'denied')
  await mutate(page, updated, '核准 provider.references')
  await query(ctx, updated, 'codex', 'w16-project', 'allowed', { failure: true })
  assert.equal(registry(host).installed[id], updated.sha256)
  await mutate(page, updated, '回退插件')
  assert.equal(registry(host).installed[id], item.sha256)
  assert.deepEqual(registry(host).grants[id] || [], [])
  assert.deepEqual(registry(host).grants[catalogItem.manifest.id], ['provider.references'])
  assert.deepEqual(registry(host).bindings, bindings)
  await query(ctx, item, 'codex', 'w16-project', 'denied')
  evidence('C05', '拒绝权限扩张，更新与回退均核对执行版本、摘要及授权差异', '新增依赖的版本未获发布，v2 获准调用后异常退出，回退再执行 v1 成功，绑定保留且旧授权未继承')
}

export async function remove(ctx, item) {
  const { page, host } = ctx
  const id = item.manifest.id
  await switchPane(page, '已登记插件')
  await mutate(page, item, '停用插件')
  // A closed review can also mean a failed or uncertain command. Check the
  // target and its refreshed card before attributing a failure to the next click.
  const disabled = registry(host)
  assert(disabled.disabled.includes(id), 'Plugin did not stop on the target')
  assert(disabled.bindings.some(binding => binding.plugin === id), 'Stopping removed a binding')
  await button(card(page, item), '启用插件').waitFor()
  assert(await button(card(page, item), '卸载插件').isDisabled())
  await switchPane(page, '能力绑定')
  const row = management(page).locator('.pm-item').filter({ hasText: item.manifest.capabilities[0].id + ' → ' + id })
  await button(row, '解除绑定').click()
  await review(page, { expected: [id] })
  assert(!registry(host).bindings.some(binding => binding.plugin === id), 'Target still has the plugin binding')
  await switchPane(page, '已登记插件')
  await card(page, item).getByText('绑定 无', { exact: true }).waitFor()
  await mutate(page, item, '卸载插件')
  assert(!registry(host).installed[id])
  assert(!registry(host).bindings.some(binding => binding.plugin === id))
  assert(existsSync(join(host.state, 'data', id, 'retained')))
}

async function deniedBinding(ctx) {
  const { page, other, evidence } = ctx
  await ctx.go(ctx.other)
  await open(page)
  const panel = management(page)
  await panel.getByText(/目标未配置可用目录/).waitFor()
  assert.equal(await panel.getByLabel('选择 v1 程序').count(), 0)
  assert.equal(await panel.getByText(ctx.catalogItem.sha256).count(), 0)
  const before = registry(other.host).bindings
  await switchPane(page, '能力绑定')
  await panel.getByLabel('能力', { exact: true }).selectOption('usage.collect')
  await panel.getByLabel('实现', { exact: true }).selectOption('usage')
  await panel.getByText('目标未委托整应用绑定权限。', { exact: true }).waitFor()
  assert.equal(await panel.getByLabel('实例标识').count(), 0)
  assert(await button(panel, '预演绑定').isDisabled())
  assert.deepEqual(registry(other.host).bindings, before)
  evidence('A06', '乙只委托特定 Codex 实例，不能代行全应用绑定', '按应用的采集器预演禁用，绑定原样保留，乙也未获得甲的上传目录', other)
  await ctx.go()
}

export async function run(ctx) {
  await deniedBinding(ctx)
  const item = reader()
  await install(ctx, item)
  await alternative(ctx)
  await authorization(ctx, item)
  await version(ctx, item)
  await suites(ctx)
  await remove(ctx, item)
  await remove(ctx, ctx.catalogItem)
  ctx.evidence('C04', '停用并解除绑定后才能卸载，私有数据保留', '两个实现均从目标注销，绑定已移除，原数据文件仍在')
  await closeManagement(ctx.page)
}
