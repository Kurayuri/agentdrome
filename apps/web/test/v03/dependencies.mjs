// U01. Two real registries, browser enrollment, signed-in operators and
// a temporary read-only browser. No direct management calls or state writes.
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'
import { discoveries, fixture, inspect, mutate, open, publish, switchPane, upload } from './plugins-fixture.mjs'

const step = title => console.log('[dependencies] ' + title)
const long = 'brief.' + 'x'.repeat(90)
const capability = (id, dependency, visibility = 'public') => ({
  id, title: 'Test service', effect: 'read', visibility, inject: dependency ? [dependency] : [],
})
function program(id, capabilities) {
  const requires = [...new Set(capabilities.flatMap(c => c.inject))]
  return fixture('1', id, { capabilities, requires }, '(home / "unexpected-invocation").touch()\nresult = {}')
}

async function install(page, item) {
  await switchPane(page, '安装与更新')
  await upload(page, item)
  await inspect(page, item)
  await publish(page, item)
  await mutate(page, item, '启用插件')
}

async function query(page, name, version = '1') {
  const panel = management(page)
  await panel.getByLabel('能力标识', { exact: true }).fill(name)
  await panel.getByLabel('能力版本', { exact: true }).fill(version)
  await button(panel, '查询依赖').click()
  const result = panel.getByRole('region', { name: '依赖解析结果' })
  await result.getByText(name + ' · v' + version, { exact: true }).first().waitFor()
  return result
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  const hub = await prepareConsole(context, { role: 'hub', name: 'Registry A' })
  machines.push(hub)
  const target = await prepareConsole(context, { name: 'Registry B' })
  machines.push(target)
  step('Install two v1 programs and a closed path through the local console')
  await open(target.page)
  await install(target.page, program('ui-summary', [
    capability('brief.show', 'brief.feed'), capability('brief.leaf'), capability('brief.loop', 'brief.back'),
    capability('brief.missing', long), capability('brief.restricted', 'brief.private'),
  ]))
  await install(target.page, program('ui-source', [
    capability('brief.feed', 'brief.leaf'), capability('brief.back', 'brief.loop'),
    capability('brief.private', undefined, 'private'),
  ]))
  const before = discoveries(target.host)
  assert.deepEqual(before, ['ui-summary 1', 'ui-source 1'])
  await closeManagement(target.page)
  await pairConsoles(hub, target, ['plugins.read', 'collection.read'])

  step('Inspect a delegated chain from both ends without invoking either program')
  const page = hub.page
  const panel = management(page)
  await switchTarget(page, target.name)
  await open(page, '依赖视图')
  let result = await query(page, 'brief.show')
  await result.getByText(/选中实现.*ui-summary/).waitFor()
  await result.getByText('已就绪', { exact: true }).waitFor()
  const links = result.getByRole('region', { name: '必需依赖' })
  const rows = links.locator('.pm-connection')
  assert.equal(await rows.count(), 2)
  assert.equal(await rows.filter({ hasText: 'brief.show' }).filter({ hasText: 'brief.feed' }).count(), 1)
  assert.equal(await rows.filter({ hasText: 'brief.feed' }).filter({ hasText: 'brief.leaf' }).count(), 1)
  await button(links, '查看 brief.leaf · v1').click()
  await links.getByRole('button', { name: '查看 brief.show · v1' }).waitFor()
  assert.equal(await panel.getByLabel('能力标识', { exact: true }).inputValue(), 'brief.leaf')
  assert.equal(await rows.count(), 2)

  step('Check the cycle, permission, contract version and missing provider on a narrow screen')
  result = await query(page, 'brief.loop')
  await result.getByText('等待依赖 · 循环依赖', { exact: true }).waitFor()
  const chain = result.getByRole('region', { name: '阻塞链' }).getByRole('listitem')
  assert.deepEqual((await chain.allTextContents()).map(row => row.split(' · ')[0]),
    ['brief.loop', 'brief.back', 'brief.loop'])
  result = await query(page, 'brief.restricted')
  await result.getByText('等待依赖 · 缺少权限或调用受限', { exact: true }).waitFor()
  result = await query(page, 'brief.show', '2')
  await result.getByRole('region', { name: '候选实现' }).getByText('能力版本不匹配').waitFor()
  await page.setViewportSize({ width: 360, height: 760 })
  result = await query(page, 'brief.missing')
  await result.getByText('等待依赖 · 缺少可用的依赖', { exact: true }).waitFor()
  await result.getByRole('region', { name: '阻塞链' }).getByText(long + ' · v1').waitFor()
  assert(await panel.evaluate(el => [el, el.querySelector('.management-body'), ...el.querySelectorAll('.pm-connection, .pm-endpoint')]
    .every(node => node.scrollWidth <= node.clientWidth + 1)), 'Dependency report exceeds the mobile dialog')
  assert(await result.locator('.pm-endpoint button').evaluateAll(buttons => buttons.length >= 2 &&
    buttons.every(node => node.scrollHeight <= node.clientHeight + 1)), 'A wrapped identifier overlaps its plugin label')
  await page.setViewportSize({ width: 1280, height: 820 })

  step('Switch registries, revoke access, and ensure the old report is gone')
  await switchTarget(page, hub.name)
  await open(page, '依赖视图')
  assert.equal(await panel.getByLabel('能力标识', { exact: true }).inputValue(), '')
  result = await query(page, 'brief.show')
  await result.getByText('目标未登记提供此能力的插件。').waitFor()
  assert(!(await result.innerText()).includes('ui-summary'))
  await switchTarget(page, target.name)
  await open(page, '依赖视图')
  result = await query(page, 'brief.show')
  await result.getByText(/选中实现.*ui-summary/).waitFor()
  await openPairing(target.page)
  await selectPermission(target.page, 'plugins.read', false)
  await button(management(target.page), '预览委托变更').click()
  await review(target.page, { expected: ['collection.read'] })
  await page.bringToFront()
  await button(panel, '重新核对').click()
  await panel.getByText('当前目标未委托查看插件与套件。').waitFor()
  assert.equal(await panel.getByLabel('能力标识', { exact: true }).count(), 0)
  assert(!(await panel.innerText()).includes('ui-summary'))
  const guest = await browser.newPage({ locale: 'zh-CN', serviceWorkers: 'block' })
  const { web } = JSON.parse(readFileSync(join(target.host.state, 'endpoint.json'), 'utf8'))
  await guest.goto(target.host.origin + '/#token=' + web)
  await button(guest, '登录与权限').waitFor()
  assert.equal(await button(guest, '管理中心').count(), 0)
  assert.equal(await button(guest, '依赖视图').count(), 0)
  await guest.close()
  assert.deepEqual(discoveries(target.host), before)
  assert(!existsSync(join(target.host.state, 'unexpected-invocation')))
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await Promise.allSettled(machines.map(machine => machine.close()))
  await browser.close()
}
