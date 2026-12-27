// One actual mTLS hub, two independent browser-enrolled nodes and divergent
// plugin grants. No setup through pair files, API calls or bare CLI commands.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, openPairing, pairConsoles, prepareConsole, review,
  selectPermission, switchTarget } from './pairing-fixture.mjs'
import { bind, card, discoveries, fixture, inspect, mutate, open, publish, registry,
  staged, switchPane, upload } from './plugins-fixture.mjs'

const step = title => console.log('[plugins-remote] ' + title)

async function grantExecution({ page }, enabled) {
  await openPairing(page)
  await selectPermission(page, 'plugins.execute', enabled)
  const panel = management(page)
  if (enabled) {
    const choice = panel.locator('.pair-choice').filter({ has: page.locator('input[value="plugins.bind"]') })
    await choice.locator('summary').click()
    await choice.getByLabel('应用 ID').fill('codex')
    await choice.getByLabel('实例 ID').fill('project-1')
    await button(choice, '添加范围').click()
  }
  await button(panel, '预览委托变更').click()
  await review(page, { expected: ['plugins.read', 'plugins.bind:codex:project-1'] })
  await closeManagement(page)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  for (const [role, name] of [['hub', 'Hub'], ['node', 'Target'], ['node', 'Other']]) {
    machines.push(await prepareConsole(context, { role, name }))
  }
  const [hub, target, other] = machines
  const { page } = hub
  const panel = management(page)
  const item = fixture('1')
  step('Pair a read-only node and a target with upload but no execution authority')
  await pairConsoles(hub, target, ['plugins.read', 'plugins.upload', 'plugins.install',
    'plugins.lifecycle', 'plugins.authorize'])
  await pairConsoles(hub, other, ['plugins.read'])
  await switchTarget(page, other.name)
  await open(page)
  assert.equal(await panel.getByLabel('选择 v1 程序').count(), 0)
  await switchTarget(page, target.name)
  await open(page)
  await upload(page, item)
  assert(await button(staged(page, item), '核对并信任程序').isDisabled())
  await closeManagement(page)
  await open(target.page)
  await management(target.page).getByText(/暂无文件/).waitFor()
  assert.equal(await staged(target.page, item).count(), 0, 'Local principal must not inherit a hub upload')
  assert.deepEqual(discoveries(target.host), [])

  step('An authorization revision invalidates earlier uploads')
  await grantExecution(target, true)
  await open(page)
  await panel.getByText(/暂无文件/).waitFor()
  assert.equal(await staged(page, item).count(), 0)
  await upload(page, item)
  await inspect(page, item)
  assert.deepEqual(discoveries(target.host), [item.manifest.id + ' 1'])
  await publish(page, item)
  await mutate(page, item, '启用插件')
  await mutate(page, item, '核准 provider.references')
  assert.deepEqual(registry(target.host).grants[item.manifest.id], ['provider.references'])

  step('Limit binding to one explicitly delegated application and instance')
  await switchPane(page, '能力绑定')
  await panel.getByLabel('能力', { exact: true }).selectOption('fixture.read')
  await panel.getByLabel('应用标识').fill('agy')
  await panel.getByLabel('实例标识').fill('project-1')
  await panel.getByLabel('实现', { exact: true }).selectOption(item.manifest.id)
  await button(panel, '预演绑定').click()
  await panel.getByRole('alert').first().waitFor()
  assert.equal(registry(target.host).bindings.filter(b => b.plugin === item.manifest.id).length, 0)
  await bind(page, item, 'codex', 'project-1')
  assert.deepEqual(registry(target.host).bindings.filter(b => b.plugin === item.manifest.id),
    [{ app: 'codex', instance: 'project-1', plugin: item.manifest.id, capability: 'fixture.read' }])

  step('Revoking code execution during a pending approval never runs the candidate')
  const update = fixture('2')
  await switchPane(page, '安装与更新')
  await upload(page, update)
  await button(staged(page, update), '核对并信任程序').click()
  const draft = page.getByRole('dialog', { name: '核对管理操作', exact: true })
  await draft.waitFor()
  await grantExecution(target, false)
  await page.bringToFront()
  await button(draft, '确认执行').click()
  await draft.waitFor({ state: 'hidden' })
  await panel.getByRole('alert').first().waitFor()
  assert.deepEqual(discoveries(target.host), [item.manifest.id + ' 1'])
  assert.equal(registry(target.host).installed[item.manifest.id], item.sha256)
  await switchTarget(page, other.name)
  await open(page, '已登记插件')
  await panel.getByLabel('搜索插件').waitFor()
  assert.equal(await card(page, item).count(), 0)
  for (const machine of [hub, other]) {
    assert.deepEqual(discoveries(machine.host), [])
    assert(!registry(machine.host).installed[item.manifest.id])
  }
  assert.deepEqual(errors, [])
  step('Passed with independently scoped remote approval and unchanged control nodes')
} finally {
  try { await Promise.all(machines.map(machine => machine.close())) } finally { await browser.close() }
}
