// T03. Build only offline media before enrollment. Every registration,
// permission, binding and query comes from the original hub page.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { calls, operation } from '../operations-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { example, variant } from '../packages-media.mjs'
import { active, folder, inspect, install, installed, marker, toggle, upload } from '../packages-ui.mjs'
import { bind, card, open, registry, switchPane } from '../plugins-fixture.mjs'
import { inspect as select, root, state } from './evidence.mjs'

export const grants = ['plugins.read', 'plugins.upload', 'plugins.pages', 'plugins.lifecycle',
  'plugins.authorize', 'plugins.bind', 'plugins.package_install', 'plugins.package_upgrade',
  'plugins.package_rollback', 'plugins.package_uninstall']
export const otherGrants = ['plugins.read']

export function installation(ctx) {
  const temp = mkdtempSync(join(realpathSync(tmpdir()), 'agentdrome-w16-examples-'))
  ctx.cleanup(() => rmSync(temp, { recursive: true, force: true }))
  const media = join(temp, 'packages')
  execFileSync('python3', ['-B', join(root, 'examples/usage-brief/build.py'), '--output', media],
    { cwd: root, stdio: ['ignore', 'ignore', 'inherit'] })
  ctx.packages = ['rust-quota', 'cordis-minimal', 'usage-brief'].map(id => example(id, join(media, id)))
  return { target: { env: { AGENTDROME_NODE_BIN: process.execPath } } }
}

export function prepare(ctx) {
  const mixed = ctx.packages.find(item => item.manifest.id === 'usage-brief')
  ctx.expanded = variant(ctx.host, 'expanded', mixed.root)
}

function ledger(host) {
  const read = sql => select(host, 'data/telemetry/ledger.db', sql)
  const data = read('SELECT body FROM entries ORDER BY node,kind,app,id')
  const usage = read("SELECT body FROM reported WHERE kind='usage' AND origin<>'gateway'")
  const requests = usage.reduce((n, row) => n + JSON.parse(row.body).metric.usage.requests, 0)
  assert(Number.isSafeInteger(requests) && requests > 0, 'Expected the records collected in E05')
  return { data, requests, quotaCalls: calls(host) }
}

// A registry receipt can precede the script's ready acknowledgement.
// Observe readiness, then explicitly refresh the directory. Never send a
// second management change or rely on the previous page being mounted.
async function directory({ page, host, target, hub }, item) {
  const { plugin, capability } = item.manifest.navigation[0]
  const saved = active(host, item)
  for (const component of item.manifest.components) {
    assert(!saved.disabled.includes(component.manifest.id))
    if (component.runtime !== 'cordis') continue
    await switchPane(page, '检查插件')
    const row = management(page).getByRole('article', { name: '脚本 ' + component.manifest.id, exact: true })
    await row.waitFor()
    const ready = row.getByText('已就绪', { exact: true })
    if (!await ready.isVisible()) await button(management(page), '重新检查').click()
    await ready.waitFor()
  }
  await closeManagement(page)
  const node = state(target, 'identity').id
  const [reply] = await Promise.all([
    page.waitForResponse(response => response.url() === hub.host.origin + '/api/v1/management' &&
      response.request().postDataJSON().command?.action === 'plugins.pages'),
    button(page, '刷新').click(),
  ])
  assert(reply.ok())
  const { result } = await reply.json()
  assert.equal(result.node, node)
  const entries = result.entries.filter(e => e.plugin === plugin && e.capability === capability)
  assert.equal(entries.length, 1, 'Expected one current directory entry for ' + capability)
  assert.match(entries[0].generation, /^[a-f0-9]{64}$/)
  return entries[0].generation
}

async function query(ctx, item, requests) {
  const { page, target, hub } = ctx
  const { plugin, title, capability } = item.manifest.navigation[0]
  const generation = await directory(ctx, item)
  await page.getByRole('navigation').getByRole('link', { name: title, exact: true }).click()
  const panel = page.getByRole('region', { name: '目录包入口' })
  await panel.getByText(target.name, { exact: false }).waitFor()
  const trial = capability === 'quota.check'
  if (trial) {
    for (const [field, value] of Object.entries({ limit: '12', used: '4', requested: '9' }))
      await panel.locator('input[name="' + field + '"]').fill(value)
  }
  const [reply] = await Promise.all([
    page.waitForResponse(response => response.url() === hub.host.origin + '/api/v1/management' &&
      response.request().postDataJSON().command?.action === 'plugins.page_read'),
    button(panel, '查询').click(),
  ])
  const { node, command } = reply.request().postDataJSON()
  assert.equal(node, state(target, 'identity').id)
  assert.deepEqual([command.input.plugin, command.input.query, command.input.generation], [plugin, capability, generation])
  assert(reply.ok())
  const body = await reply.json()
  assert.equal(body.node, node)
  if (trial) {
    assert.deepEqual(body.result, { available: 8, allowed: false })
    await panel.getByText('否', { exact: true }).waitFor()
  } else {
    assert.equal(body.result.requests, requests)
    if (capability === 'brief.report') await panel.getByText('已保存 ' + requests + ' 次请求', { exact: false }).waitFor()
  }
  await panel.getByText(String(trial ? 8 : requests), { exact: true }).first().waitFor()
  await open(page, '目录包')
  return generation
}

async function isolation(ctx, mixed) {
  const { page, other, hub, evidence } = ctx
  for (const machine of [other, hub]) {
    await ctx.go(machine)
    await open(page, '目录包')
    const panel = management(page)
    await panel.getByText('当前目标未安装目录包。').waitFor()
    assert.equal(await folder(page, 'expanded').count(), 0)
    assert.equal(await installed(page, mixed).count(), 0)
    assert.equal(await panel.getByLabel('选择插件目录').count(), machine === other ? 0 : 1)
    assert(!(await panel.innerText()).includes(mixed.sha256))
  }
  await ctx.go()
  await open(page, '目录包')
  await marker(page, mixed).waitFor()
  evidence('A06', '切到乙和中心时仅列出各自的目录包，乙未获上传权',
    '甲的混合包和升级目录没有出现在乙或中心。乙不提供上传，返回甲重新核对原摘要', other)
}

async function upgrade(ctx, mixed, requests, initial) {
  const { page, host, expanded, evidence } = ctx
  const [rust, script] = mixed.manifest.components
  const id = script.manifest.id
  const original = active(host, mixed).installed
  const sha256 = original[rust.manifest.id]
  await bind(page, { ...rust, sha256 }, 'codex', 'default', 'brief.report')
  const before = registry(host).bindings
  assert.deepEqual(before.filter(b => b.plugin === rust.manifest.id), [
    { app: 'codex', instance: 'default', capability: 'brief.report', plugin: rust.manifest.id },
  ])
  await switchPane(page, '目录包')
  const staged = await inspect(page, expanded, folder(page, 'expanded'))
  await button(staged, '预演整包更新').click()
  await review(page, { expected: [mixed.sha256, expanded.sha256, '新增权限 local-data', '新增依赖 provider.references'] })
  await marker(page, expanded).waitFor()
  const changed = active(host, expanded)
  assert.notEqual(expanded.sha256, mixed.sha256)
  assert.notEqual(changed.installed[id], original[id])
  assert.equal(changed.installed[rust.manifest.id], sha256)
  assert(changed.disabled.includes(id) && !changed.disabled.includes(rust.manifest.id))
  assert.deepEqual(changed.bindings, before)
  assert.deepEqual(changed.grants[id] ?? [], [])
  const title = allow => (allow ? '核准' : '撤回') + ' provider.references'
  const generations = new Set([initial])
  for (const grant of [true, false]) {
    await switchPane(page, '已登记插件')
    await button(card(page, script), title(grant)).click()
    await review(page, { expected: [id, 'provider.references'] })
    await button(card(page, script), title(!grant)).waitFor()
    assert.deepEqual(active(host, expanded).grants[id] ?? [], grant ? ['provider.references'] : [])
    if (grant) {
      await toggle(page, host, expanded, script, true)
      generations.add(await query(ctx, expanded, requests))
    }
  }
  evidence('C08', '混合包扩权后新依赖单独审批', '甲仅停用变更的脚本，新增依赖初始未授权，核准后启用并查询新版简报，再撤回并回读')
  await switchPane(page, '目录包')
  await button(installed(page, expanded), '预演整包回退').click()
  await review(page, { expected: [expanded.sha256, mixed.sha256, '移除权限 local-data'] })
  await marker(page, mixed).waitFor()
  const back = active(host, mixed)
  assert.deepEqual(back.installed, original)
  assert.deepEqual(back.bindings, before)
  assert.deepEqual(back.grants[id] ?? [], [])
  assert(!back.disabled.includes(rust.manifest.id))
  if (back.disabled.includes(id)) await toggle(page, host, mixed, script, true)
  generations.add(await query(ctx, mixed, requests))
  assert.equal(generations.size, 3, 'Initial, upgraded and restored pages must have distinct generations')
  evidence('C05', '整包更新和回退保留指定绑定，回退后可执行旧版',
    '初装、更新、回退的页面代际各不相同。回退后 Rust → Cordis → 账本读到 ' + requests + ' 次请求，绑定不变且未恢复撤销的权限')
  await switchPane(page, '能力绑定')
  const row = management(page).locator('.pm-item').filter({ hasText: 'brief.report → ' + rust.manifest.id })
  await button(row, '解除绑定').click()
  await review(page, { expected: [rust.manifest.id] })
  assert(!registry(host).bindings.some(b => b.plugin === rust.manifest.id))
}

const receipts = machine => (state(machine, 'management.operations.v1') ?? [])
  .map(entry => entry.record).filter(row => row.action.startsWith('plugins.package_'))

export async function run(ctx) {
  const { page, host, target, other, hub, standalone, evidence } = ctx
  const controls = [hub, other, standalone].map(machine => ({ machine, before: registry(machine.host) }))
  const original = registry(host)
  const saved = ledger(host)
  for (const item of ctx.packages) {
    const { components, id } = item.manifest
    await open(page, '目录包')
    await upload(page, item)
    await install(page, host, item, await inspect(page, item))
    for (const component of [...components].reverse()) await toggle(page, host, item, component, true)
    const initial = await query(ctx, item, saved.requests)
    for (const { machine, before } of controls) assert.deepEqual(registry(machine.host), before)
    if (id === 'usage-brief') {
      await isolation(ctx, item)
      await upgrade(ctx, item, saved.requests, initial)
    }
    for (const component of components) await toggle(page, host, item, component, false)
    await switchPane(page, '目录包')
    await button(installed(page, item), '预演整包卸载').click()
    await review(page, { expected: [item.sha256, '本机用户数据保留'] })
    await management(page).getByText('当前目标未安装目录包。').waitFor()
    const after = registry(host)
    assert(!after.packages?.[id])
    assert.deepEqual(after.installed, original.installed)
    assert.deepEqual(after.disabled, original.disabled)
    assert.deepEqual(after.grants, original.grants)
    assert.deepEqual(after.bindings, original.bindings)
    assert.deepEqual(ledger(host), saved)
    await closeManagement(page)
  }
  const writes = receipts(target)
  assert.deepEqual(writes.map(row => row.action), ['upload', 'install', 'uninstall', 'upload', 'install',
    'uninstall', 'upload', 'install', 'upgrade', 'rollback', 'uninstall'].map(name => 'plugins.package_' + name))
  for (const row of writes) operation(host, row.id, 'succeeded', ['preview', 'started', 'ok'])
  for (const { machine, before } of controls) {
    assert.deepEqual(registry(machine.host), before)
    assert.deepEqual(receipts(machine), [])
  }
  assert.equal(ctx.context.pages().length, 1)
  assert.equal(ctx.context.pages()[0], hub.page)
  evidence('C03', '从同一中心向甲上传三种目录包，核对整包与组件摘要、独立启用并查询',
    '纯 Rust 试算剩余 8，申请 9 被拒。纯 Cordis 和混合包均读取到甲的 ' + saved.requests + ' 次已保存请求')
  evidence('C04', '逐包停用和卸载后核对数据与节点隔离',
    '甲的 11 次目录包变更均有独立成功回执，原登记、绑定、授权、账本与配额调用数保持不变，中心、乙和单机无目录包变更')
}
