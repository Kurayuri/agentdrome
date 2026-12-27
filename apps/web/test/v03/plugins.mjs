// W09/W10. All approvals and mutations go through browser controls.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { management, prepareConsole, review } from './pairing-fixture.mjs'
import { bind, card, catalog, discoveries, fixture, inspect, mutate, publish, registry, switchPane, upload } from './plugins-fixture.mjs'

const step = title => console.log('[plugins] ' + title)
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let system
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  system = await prepareConsole(context, { name: 'Plugin test', role: 'standalone' })
  const { page, host } = system
  const errors = []
  page.on('pageerror', error => errors.push(error.name))
  const panel = management(page)
  const first = fixture()
  const second = fixture('2')
  const other = fixture('3', 'web-alternative')
  const id = first.manifest.id
  const otherId = other.manifest.id
  const grants = () => registry(host).grants[id] || []
  const bindings = () => registry(host).bindings.filter(row => row.capability === 'fixture.read')
  catalog(host, other)

  step('Bounded upload, digest review, cancellation and one explicit discovery')
  await page.getByRole('navigation').getByRole('link', { name: '插件管理', exact: true }).click()
  await button(page, '管理插件与套件').click()
  await panel.getByLabel('搜索插件').waitFor()
  await switchPane(page, '安装与更新')
  await upload(page, first)
  await page.setViewportSize({ width: 390, height: 844 })
  assert(await panel.evaluate(el => [el, el.querySelector('.management-body')].every(node =>
    node.scrollWidth <= node.clientWidth + 1)), 'Plugin management overflows the mobile dialog')
  await page.setViewportSize({ width: 1280, height: 820 })
  assert.deepEqual(discoveries(host), [])
  assert(!registry(host).installed[id])
  await inspect(page, first, true)
  assert.deepEqual(discoveries(host), [])
  await inspect(page, first)
  assert.deepEqual(discoveries(host), [id + ' 1'])
  assert(!registry(host).installed[id])
  await publish(page, first)
  assert.deepEqual(discoveries(host), [id + ' 1'], 'Publication reran discovery')
  assert.equal(registry(host).installed[id], first.sha256)
  assert(registry(host).disabled.includes(id))
  assert.deepEqual(grants(), [])

  step('Enable, grant each dependency independently and bind one exact instance')
  await mutate(page, first, '启用插件')
  assert(!registry(host).disabled.includes(id))
  await mutate(page, first, '核准 provider.references')
  assert.deepEqual(grants(), ['provider.references'])
  await mutate(page, first, '核准 account.get')
  assert.deepEqual(grants(), ['account.get', 'provider.references'])
  await mutate(page, first, '撤回 account.get')
  assert.deepEqual(grants(), ['provider.references'])
  await bind(page, first, 'codex', 'project-1')
  const bound = { app: 'codex', instance: 'project-1', plugin: id, capability: 'fixture.read' }
  assert.deepEqual(bindings(), [bound])

  step('Install a second implementation from a protected source and keep the first binding')
  await switchPane(page, '安装与更新')
  await button(panel, '核对目录程序').click()
  await review(page, { cancel: true, expected: [other.sha256, 'test-catalog', otherId] })
  assert.deepEqual(discoveries(host), [id + ' 1'])
  await button(panel, '核对目录程序').click()
  await review(page, { expected: [other.sha256, 'test-catalog', otherId] })
  await publish(page, other)
  await mutate(page, other, '启用插件')
  await mutate(page, other, '核准 account.get')
  await bind(page, other, 'agy', 'default')
  const otherBinding = { app: 'agy', instance: 'default', plugin: otherId, capability: 'fixture.read' }
  assert.deepEqual(bindings(), [bound, otherBinding])
  assert.deepEqual(registry(host).grants[otherId], ['account.get'])

  step('Upgrade and rollback preserve targets and unrelated grants, never reuse a changed digest')
  await switchPane(page, '安装与更新')
  await upload(page, second)
  await inspect(page, second)
  await publish(page, second, true)
  assert.equal(registry(host).installed[id], second.sha256)
  assert(!registry(host).disabled.includes(id))
  assert.deepEqual(grants(), [])
  assert.deepEqual(bindings(), [bound, otherBinding])
  await mutate(page, second, '核准 account.get')
  await mutate(page, second, '回退插件')
  assert.equal(registry(host).installed[id], first.sha256)
  assert.deepEqual(grants(), [])
  assert.deepEqual(registry(host).grants[otherId], ['account.get'])
  assert.deepEqual(bindings(), [bound, otherBinding])
  assert.deepEqual(discoveries(host), [id + ' 1', otherId + ' 3', id + ' 2'])

  step('Suites preserve shared components and explicit choices')
  await switchPane(page, '套件')
  for (const [suite, action] of [['codex','安装套件'], ['agy','安装套件'], ['codex','更新套件'], ['codex','卸载套件']]) {
    const panel = management(page).getByRole('region', { name: '套件 ' + suite, exact: true })
    await button(panel, action).click()
    await review(page, { expected: [suite === 'codex' ? 'Codex' : 'Antigravity'] })
    assert.equal(!!registry(host).suites.installed[suite], action !== '卸载套件')
  }
  assert(registry(host).suites.installed.agy)
  assert(!registry(host).disabled.includes('accounts'))
  assert.deepEqual(bindings(), [bound, otherBinding])

  step('Disable, unbind and unregister without removing data')
  await switchPane(page, '已登记插件')
  await mutate(page, first, '停用插件')
  assert(await button(card(page, first), '卸载插件').isDisabled())
  await switchPane(page, '能力绑定')
  const row = panel.locator('.pm-item').filter({ hasText: 'fixture.read → ' + id })
  await button(row, '解除绑定').click()
  await review(page, { expected: [id, 'project-1'] })
  await switchPane(page, '已登记插件')
  await mutate(page, first, '卸载插件')
  assert(!registry(host).installed[id])
  assert.deepEqual(bindings(), [otherBinding])
  assert(existsSync(join(host.state, 'data', id, 'retained')))
  assert.deepEqual(errors, [])
  step('Passed with independent read-only registry and audit checks')
} finally {
  await system?.close()
  await browser.close()
}
