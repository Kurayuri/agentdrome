// U02. Two independent installations, one scoped delegation. Read-only
// verification of identity and routing follows each visible approval.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { card, discoveries, fixture, inspect, mutate, open, publish, registry, switchPane, upload } from './plugins-fixture.mjs'
import { staged } from './packages-media.mjs'
import { folder, inspect as inspectPackage, install, toggle } from './packages-ui.mjs'

const step = message => console.log('[services-plugins] ' + message)
const entry = (page, id) => card(page, { manifest: { id } })
const state = detail => detail.getByRole('region', { name: '实际服务状态' })
const actual = (host, capability, instance) => registry(host).bindings.find(b =>
  b.capability === capability && b.app === 'codex' && b.instance === instance)?.plugin

function alternate() {
  const dir = process.env.AGENTDROME_TEST_PROGRAMS || (process.env.AGENTDROME_TEST_BIN ?
    dirname(process.env.AGENTDROME_TEST_BIN) : resolve(import.meta.dirname, '../../../../target/debug'))
  const id = 'routing-ordered'
  const file = join(dir, 'agentdrome-' + id)
  const bytes = readFileSync(file)
  return {
    manifest: { id, requires: [] }, sha256: createHash('sha256').update(bytes).digest('hex'),
    file: { name: 'agentdrome-' + id, mimeType: 'application/octet-stream', buffer: bytes },
  }
}

function reader(id, missing = false) {
  const requires = missing ? ['absent.read'] : []
  return fixture('1', id, { apps: ['codex'], instances: ['default', 'night'], requires,
    capabilities: [{ id: missing ? 'view.read' : 'team.read', title: 'Test reader', effect: 'read', inject: requires }],
  }, '(home / "unexpected-call").touch()\nresult = {}')
}

async function register(machine) {
  const { page, host } = machine
  for (const item of [alternate(), reader('team-one'), reader('team-two'), reader('team-blocked', true)]) {
    await open(page)
    await upload(page, item)
    await inspect(page, item)
    await publish(page, item)
    await mutate(page, item, '启用插件')
  }
  const pack = staged(host, 'script', 'cordis-minimal')
  await switchPane(page, '目录包')
  await install(page, host, pack, await inspectPackage(page, pack, folder(page, 'script')))
  await toggle(page, host, pack, pack.manifest.components[0], true)
  await closeManagement(page)
}

async function details(page, plugin, capability) {
  const row = entry(page, plugin)
  const view = button(row, '查看服务 ' + capability)
  const panel = row.getByRole('region', { name: '服务详情 ' + capability })
  if (!await panel.isVisible()) {
    if (!await view.isVisible()) await row.getByText('查看能力版本与范围').click()
    await view.click()
  }
  await state(panel).waitFor()
  return panel
}

async function query(panel, field, value) {
  await panel.getByLabel(field, { exact: true }).fill(value)
  await state(panel).waitFor({ state: 'hidden' })
  await button(panel, '核对服务').click()
  await state(panel).waitFor()
}

async function classify(page) {
  const panel = management(page)
  const list = panel.getByRole('region', { name: '已登记插件' })
  await list.getByText(/登记表第 \d+ 代/).waitFor()
  const menu = list.getByLabel('筛选插件类型')
  const labels = [
    ['builtin', 'routing-fixed', '静态内置'], ['bundled', 'telemetry', '随包程序 · 进程 v1'],
    ['external', 'routing-ordered', '外部程序 · 进程 v1'], ['cordis', 'example-brief', 'Cordis 组件 · Node.js'],
  ]
  for (const [type, id, title] of labels) {
    await menu.selectOption(type)
    const row = entry(page, id)
    await row.getByText(title + ' · 启用意图 已启用', { exact: true }).waitFor()
    for (const [other, key] of labels) if (other !== type) assert.equal(await entry(page, key).count(), 0)
    if (type !== 'external') assert.equal(await button(row, '卸载插件').count(), 0)
  }
  await entry(page, 'example-brief').getByText(/目录包 cordis-minimal/).waitFor()
  await menu.selectOption('')
  await list.getByLabel('搜索插件').fill('cordis-minimal')
  await entry(page, 'example-brief').waitFor()
  assert.equal(await entry(page, 'telemetry').count(), 0)
  await list.getByLabel('搜索插件').fill('')
}

async function switchRoutes(page, target) {
  step('Switch a whole application from a linked implementation and restore it')
  let panel = await details(page, 'routing-fixed', 'routing.select')
  await state(panel).getByText(/选中实现.*routing-fixed/).waitFor()
  await state(panel).getByText(/服务第 \d+ 代.*活动调用 0/).waitFor()
  assert.equal(await panel.getByLabel('实例标识').count(), 0)
  const route = '预演绑定到 routing-ordered'
  await query(panel, '应用标识', 'agy')
  assert.equal(await button(panel, route).count(), 0)
  await panel.getByText('当前目标未委托此范围的绑定。').waitFor()
  await query(panel, '应用标识', 'codex')
  await button(panel, route).click()
  await review(page, { expected: ['影响所选应用的全部实例', 'routing-ordered', 'routing-fixed'] })
  assert.equal(actual(target.host, 'routing.select', 'default'), 'routing-ordered')
  panel = await details(page, 'routing-fixed', 'routing.select')
  await state(panel).getByText(/生效绑定 routing.select → routing-ordered/).waitFor()
  await button(panel, '预演绑定到 routing-fixed').click()
  await review(page, { expected: ['影响所选应用的全部实例', 'routing-fixed'] })
  assert.equal(actual(target.host, 'routing.select', 'default'), 'routing-fixed')

  step('Switch only a delegated instance and keep the other instance unresolved')
  panel = await details(page, 'team-one', 'team.read')
  const first = '预演绑定到 team-one'
  const second = '预演绑定到 team-two'
  await panel.getByText('存在多个可用实现，请核对绑定').waitFor()
  assert.equal(await button(panel, first).count(), 0)
  await query(panel, '实例标识', 'night')
  await button(panel, first).click()
  await review(page, { expected: ['team-one', 'night', 'team.read'] })
  assert.equal(actual(target.host, 'team.read', 'night'), 'team-one')
  panel = await details(page, 'team-two', 'team.read')
  await query(panel, '实例标识', 'night')
  await state(panel).getByText(/选中实现.*team-one/).waitFor()
  await button(panel, second).click()
  await review(page, { cancel: true, expected: ['team-one', 'team-two'] })
  assert.equal(actual(target.host, 'team.read', 'night'), 'team-one')
  panel = await details(page, 'team-two', 'team.read')
  if (await panel.getByLabel('实例标识').inputValue() !== 'night') await query(panel, '实例标识', 'night')
  await button(panel, second).click()
  await review(page, { expected: ['team-one', 'team-two'] })
  assert.equal(actual(target.host, 'team.read', 'night'), 'team-two')
  assert.equal(actual(target.host, 'team.read', 'default'), undefined)
}

async function exercise(hub, target) {
  const { page } = hub
  step('Prepare an offline script, the real optional v1 policy and synthetic services')
  await register(target)
  await pairConsoles(hub, target, ['plugins.read', 'plugins.lifecycle', 'plugins.bind:codex:night', 'plugins.bind:codex'])
  await switchTarget(page, target.name)
  await open(page, '已登记插件')
  const prior = discoveries(target.host)
  await classify(page)
  step('Distinguish a missing provider from Node unavailability without executing either service')
  const blocked = await details(page, 'team-blocked', 'view.read')
  await state(blocked).getByText('缺少可用的依赖', { exact: true }).waitFor()
  await state(blocked).getByText(/阻塞链.*absent.read/).waitFor()
  await page.setViewportSize({ width: 360, height: 780 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const unavailable = await details(page, 'example-brief', 'brief.help')
  await state(unavailable).getByText(/等待运行时.*缺少 Node.js/).waitFor()
  assert(await management(page).evaluate(el =>
    [el, ...el.querySelectorAll('.management-body, .service-detail, .service-result, .service-candidate')]
      .every(node => node.scrollWidth <= node.clientWidth + 1)), 'Service details overflow the mobile dialog')
  await page.setViewportSize({ width: 1280, height: 820 })
  await switchRoutes(page, target)

  step('Disable one linked detector, leave the other untouched, then restore it')
  const detector = entry(page, 'kicker')
  const before = registry(target.host).disabled
  assert(!before.includes('kicker'))
  assert.equal(await button(detector, '卸载插件').count(), 0)
  await button(detector, '停用插件').click()
  await review(page, { expected: ['kicker', 'kicker.check'] })
  assert.deepEqual(registry(target.host).disabled, [...before, 'kicker'].sort())
  await button(detector, '启用插件').waitFor()
  assert.equal(await button(detector, '卸载插件').count(), 0)
  await detector.getByText(/静态内置 · 启用意图 已停用/).waitFor()
  await button(detector, '启用插件').click()
  await review(page, { expected: ['kicker', 'kicker.check'] })
  assert.deepEqual(registry(target.host).disabled, before)
  assert.deepEqual(discoveries(target.host), prior)
  assert(!existsSync(join(target.host.state, 'unexpected-call')))

  step('Return to the hub and confirm that delegated switches did not change local state')
  await switchTarget(page, hub.name)
  await open(page, '已登记插件')
  await entry(page, 'kicker').waitFor()
  assert.equal(await entry(page, 'example-brief').count(), 0)
  assert.equal(await management(page).getByRole('region', { name: '实际服务状态' }).count(), 0)
  assert.equal(actual(hub.host, 'team.read', 'night'), undefined)
  assert(!registry(hub.host).disabled.includes('kicker'))
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
const dir = mkdtempSync(join(tmpdir(), 'services-plugins-'))
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', event => errors.push(event.error().name))
  await context.route('**/*', route => {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
    errors.push('Unexpected external request')
    return route.abort()
  })
  machines.push(await prepareConsole(context, { role: 'hub', name: 'Service hub' }))
  machines.push(await prepareConsole(context, { role: 'node', name: 'Service node',
    env: { AGENTDROME_NODE_BIN: join(dir, 'absent-node') } }))
  await exercise(...machines)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(machines.map(machine => machine.close()))
  await browser.close()
  rmSync(dir, { recursive: true, force: true })
}
