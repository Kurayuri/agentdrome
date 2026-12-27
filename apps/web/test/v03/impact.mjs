// U03. Only the administrator console can change these isolated registries.
// The test reads durable snapshots and independent discovery/invocation markers.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { bind, card, discoveries, fixture, inspect, mutate, open, registry, switchPane, upload } from './plugins-fixture.mjs'
import { approval } from './packages-ui.mjs'

const step = title => console.log('[impact] ' + title)
const report = page => approval(page).getByRole('region', { name: '能力影响预览' })
const targetRow = (page, kind, cap, instance = 'default') => report(page).getByRole('article', {
  name: kind + ' ' + cap + ' · Codex / ' + instance, exact: true,
})
const cap = (id, dependency, visibility = 'public') => ({
  id, title: 'Synthetic service', effect: 'read', visibility, inject: dependency ? [dependency] : [],
})

function program(id, capabilities, extra = {}) {
  return fixture('1', id, {
    apps: ['codex'], instances: ['default', 'night'], capabilities,
    requires: [...new Set(capabilities.flatMap(c => c.inject))], ...extra,
  }, '(home / "unexpected-call").touch()\nresult = {}')
}

async function inspectCurrent(page) {
  const region = report(page)
  await region.getByText(/^登记表 SHA-256 [a-f0-9]{64}$/).waitFor()
  assert.equal(await approval(page).getByText(/目标未提供能力影响预览/).count(), 0)
  return region
}

async function publish(page, item) {
  await open(page)
  await upload(page, item)
  await inspect(page, item)
  const verified = management(page).getByRole('article', { name: '暂存 ' + item.manifest.id, exact: true })
  await button(verified, '安装插件').click()
  await inspectCurrent(page)
  await review(page, { expected: [item.sha256, item.manifest.id] })
  await switchPane(page, '已登记插件')
  await button(card(page, item), '启用插件').waitFor()
}

async function prepare(page, item, action) {
  await page.bringToFront()
  await switchPane(page, '已登记插件')
  await button(card(page, item), action).click()
  return inspectCurrent(page)
}

async function access(page, item, allow) {
  const title = (allow ? '核准' : '撤回') + ' meter.read'
  const region = await prepare(page, item, title)
  await region.getByRole('region', { name: '依赖授权变化' }).getByText(title, { exact: true }).waitFor()
  await targetRow(page, allow ? '恢复' : '暂停', 'brief.show').waitFor()
  const panel = targetRow(page, allow ? '恢复' : '暂停', 'panel.render')
  const path = panel.getByRole('list', { name: (allow ? '当前' : '变更后') + '依赖链' })
  assert.deepEqual((await path.getByRole('listitem').allTextContents()).map(text => text.split(' · ')[0]),
    ['panel.render', 'brief.show', 'meter.read'])
  assert(!(await region.innerText()).includes('brief.help'))
  await review(page, { expected: [title, '授权变化 1 个插件'] })
  await button(card(page, item), (allow ? '撤回' : '核准') + ' meter.read').waitFor()
}

async function select(page, implementation) {
  await page.bringToFront()
  const panel = management(page)
  await switchPane(page, '能力绑定')
  await panel.getByLabel('能力', { exact: true }).selectOption('meter.read')
  const preview = button(panel, '预演绑定')
  await panel.getByLabel('实例标识').fill('default')
  await panel.getByLabel('实现', { exact: true }).selectOption(implementation)
  assert(await preview.isDisabled())
  await panel.getByLabel('实例标识').fill('night')
  await panel.getByLabel('实现', { exact: true }).selectOption(implementation)
  await preview.click()
  const region = await inspectCurrent(page)
  const rows = region.getByRole('article')
  assert.equal(await rows.count(), 3)
  for (const row of await rows.all()) assert((await row.getAttribute('aria-label')).endsWith('Codex / night'))
  assert(!(await region.innerText()).includes('default'))
  const changed = targetRow(page, '切换实现', 'panel.render', 'night')
  await changed.getByText('所选实现变化', { exact: true }).waitFor()
  await changed.getByRole('list', { name: '变更后依赖链' }).getByText('meter.read · v1 · ' + implementation).waitFor()
}

async function limited({ page, host }) {
  step('Check real truncation of 322 projected targets and retain the ability to disable')
  const many = program('wide-service', Array.from({ length: 46 }, (_, n) => cap('wide.read' + n)), {
    apps: Array.from({ length: 7 }, (_, n) => 'demo' + n), instances: ['default'],
  })
  await publish(page, many)
  for (const [action, kind] of [['启用插件', '恢复'], ['停用插件', '暂停']]) {
    const region = await prepare(page, many, action)
    const warning = region.getByRole('alert')
    await warning.getByText(/检查已达到上限/).waitFor()
    const omitted = Number((await warning.innerText()).match(/有 (\d+) 项已计入汇总/)?.[1])
    assert(omitted >= 66)
    const visible = await region.locator('article.impact-row').count()
    assert(visible > 0 && visible <= 256)
    assert.equal(visible + omitted, 322)
    await review(page, { expected: [kind + ' 322 项', '未列出明细'] })
    assert.equal(registry(host).disabled.includes(many.manifest.id), action === '停用插件')
  }
  assert(!existsSync(join(host.state, 'unexpected-call')))
  assert.deepEqual(discoveries(host), ['wide-service 1'])
}

async function scenarios(context) {
  const nodes = []
  try {
    const hub = await prepareConsole(context, { role: 'hub', name: 'Impact' })
    nodes.push(hub)
    const machine = await prepareConsole(context, { role: 'node', name: 'Impact target' })
    nodes.push(machine)
    const { page, host } = machine
    const meter = program('primary', [cap('meter.read', undefined, 'private')])
    const reader = program('brief', [cap('brief.show', 'meter.read'), cap('brief.help')])
    const panel = program('impact-display', [cap('panel.render', 'brief.show')])
    const other = program('alternative', [cap('meter.read', undefined, 'private')])
    const rows = () => registry(host)
    const binding = () => rows().bindings.find(b => b.capability === 'meter.read' && b.instance === 'night')
    step('Install three dormant programs; grant, revoke and restore a mandatory dependency')
    for (const item of [meter, reader, panel]) await publish(page, item)
    for (const item of [meter, reader, panel]) await mutate(page, item, '启用插件')
    await access(page, reader, true)
    assert.deepEqual(rows().grants.brief, ['meter.read'])
    await access(page, reader, false)
    assert.deepEqual(rows().grants.brief || [], [])
    await access(page, reader, true)

    step('Check the full affected chain before disable; cancellation leaves the registry unchanged')
    const before = rows()
    await page.setViewportSize({ width: 360, height: 780 })
    await page.emulateMedia({ colorScheme: 'dark' })
    const disable = await prepare(page, meter, '停用插件')
    for (const instance of ['default', 'night']) {
      for (const service of ['meter.read', 'brief.show', 'panel.render'])
        await targetRow(page, '暂停', service, instance).waitFor()
    }
    assert(!(await disable.innerText()).includes('brief.help'))
    assert(await approval(page).evaluate(el => [el, ...el.querySelectorAll('.modal-body, .impact-preview, .impact-path')]
      .every(node => node.scrollWidth <= node.clientWidth + 1)), 'Affected targets overflow the dialog')
    await review(page, { cancel: true, expected: ['暂停 6 项'] })
    assert.deepEqual(rows(), before)
    await page.setViewportSize({ width: 1280, height: 820 })

    step('Delegate only one instance and invalidate its preview with a local grant change')
    await bind(page, meter, 'codex', 'night', 'meter.read')
    await publish(page, other)
    await mutate(page, other, '启用插件')
    await closeManagement(page)
    await pairConsoles(hub, machine, ['plugins.read', 'plugins.bind:codex:night'])
    await switchTarget(hub.page, machine.name)
    await open(hub.page, '能力绑定')
    await select(hub.page, 'alternative')
    await open(page, '已登记插件')
    await mutate(page, reader, '撤回 meter.read')
    await button(card(page, reader), '核准 meter.read').waitFor()
    await hub.page.bringToFront()
    await review(hub.page, { expected: ['切换实现 3 项'] })
    await management(hub.page).getByText(/操作未完成|已变化/).first().waitFor()
    assert.equal(binding().plugin, 'primary')
    assert.deepEqual(rows().grants.brief || [], [])
    await page.bringToFront()
    await mutate(page, reader, '核准 meter.read')
    await button(card(page, reader), '撤回 meter.read').waitFor()

    step('Cancel and then approve the reviewed switch; a subsequent binding edit invalidates the older review')
    const previous = rows()
    await select(hub.page, 'alternative')
    await review(hub.page, { cancel: true, expected: ['切换实现 3 项'] })
    assert.deepEqual(rows(), previous)
    await select(hub.page, 'alternative')
    await review(hub.page, { expected: ['切换实现 3 项'] })
    assert.equal(binding().plugin, 'alternative')
    await select(hub.page, 'primary')
    await page.bringToFront()
    await bind(page, meter, 'codex', 'default', 'meter.read')
    await hub.page.bringToFront()
    await review(hub.page, { expected: ['切换实现 3 项'] })
    await management(hub.page).getByText(/操作未完成|已变化/).first().waitFor()
    assert.equal(binding().plugin, 'alternative')
    assert.equal(rows().bindings.find(b => b.capability === 'meter.read' && b.instance === 'default').plugin, 'primary')
    assert(!existsSync(join(host.state, 'unexpected-call')))
    assert.deepEqual(discoveries(host), ['primary 1', 'brief 1', 'impact-display 1', 'alternative 1'])
    assert(!Object.hasOwn(registry(hub.host).installed, 'alternative'))
    await switchTarget(hub.page, hub.name)
    await limited(hub)
  } finally {
    await Promise.allSettled(nodes.map(machine => machine.close()))
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', event => errors.push(event.error().name))
  await context.route('**/*', async route => {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
    errors.push('Unexpected external request')
    return route.abort()
  })
  await scenarios(context)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await browser.close()
}
