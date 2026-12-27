// J04/U05, through the built dashboard and two real disposable installations.
// Build media first with examples/usage-brief/build.py --pages. All changes,
// including dependency grants, pairing and layout edits, are browser actions.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, openPairing, pairConsoles, prepareConsole, review,
  selectPermission, switchTarget } from './pairing-fixture.mjs'
import { open } from './plugins-fixture.mjs'
import { approval, toggle } from './packages-ui.mjs'
import { activate, changes, observe, sample, telemetry, writer, writingPackage } from './package-frame-host-fixtures.mjs'

const step = label => console.log('[package-pages]', label)
const link = (page, name) => page.getByRole('navigation').getByRole('link', { name, exact: true })
const group = (page, name) => page.getByRole('navigation').getByRole('group', { name, exact: true })
const frame = page => page.frameLocator('iframe[sandbox="allow-scripts"]')
const panel = page => page.getByRole('region', { name: '目录包入口' })
const missing = page => page.getByText('该入口在当前节点不可用', { exact: true })
const env = { AGENTDROME_NODE_BIN: process.execPath }

async function frameQuery(page, label) {
  const area = frame(page)
  const action = button(area, label)
  await action.click()
  await action.locator('..').getByText('已读取', { exact: true }).waitFor()
  return area.locator('output').allTextContents()
}

async function brief(hub, commands) {
  const { page } = hub
  const mixed = sample('usage-brief')
  step('Hybrid scoped help survives a missing service')
  await activate(hub, mixed)
  await telemetry(page, false)
  await link(page, '简报帮助').click()
  await button(panel(page), '查询').click()
  await panel(page).getByText(/简报只读已保存的账本/).waitFor()
  for (const name of ['用量简报', '阅读用量简报']) assert.equal(await link(page, name).count(), 0)
  await telemetry(page, true)
  await link(page, '阅读用量简报').click()
  await button(panel(page), '查询').click()
  await panel(page).getByText(/已保存 0 次请求/).waitFor()
  await link(page, '用量简报').click()
  assert.deepEqual(await frameQuery(page, '读取简报'), ['0', '未知', '未读取'])
  assert.match((await frameQuery(page, '读取说明'))[2], /简报只读已保存的账本/)
  const before = commands.length
  step('Revoke while mounted, reload a stale deep link, restore without auto-invoking')
  await telemetry(page, false)
  await missing(page).waitFor()
  assert.equal(await page.locator('iframe').count(), 0)
  await page.reload()
  await link(page, '简报帮助').waitFor()
  await missing(page).waitFor()
  assert.equal(await link(page, '用量简报').count(), 0)
  assert.equal(await panel(page).count(), 0)
  await button(page, '打开插件与套件').click()
  await button(management(page), '依赖视图').click()
  const lookup = management(page).getByRole('region', { name: '能力依赖', exact: true })
  await lookup.getByLabel('能力标识').fill('brief.show')
  await lookup.getByLabel('应用标识').fill('')
  await button(lookup, '查询依赖').click()
  const blocked = lookup.getByRole('region', { name: '依赖解析结果' })
  await blocked.getByText(/等待依赖/).first().waitFor()
  assert((await blocked.innerText()).includes('telemetry.summary'))
  await closeManagement(page)
  await telemetry(page, true)
  await button(frame(page), '读取简报').waitFor()
  assert.equal(commands.length, before)
  assert.deepEqual(await frame(page).locator('output').allTextContents(), ['未读取', '未读取', '未读取'])
}

async function organize(page) {
  const dialog = page.getByRole('dialog')
  const select = name => dialog.locator('.nav-category-list').getByRole('button', { name: new RegExp(name) }).click()
  await button(page, '整理导航').click()
  await button(dialog, '新建分组').click()
  await dialog.getByLabel('分组名称').fill('测试分组')
  await button(dialog, '创建').click()
  for (const name of ['简报帮助', '用量简报', '阅读用量简报']) {
    await select('扩展')
    await dialog.getByLabel(name + '的分组', { exact: true }).selectOption({ label: '测试分组' })
  }
  await button(dialog, '上移用量简报').click()
  await button(dialog, '隐藏阅读用量简报').click()
  await button(dialog, '重命名分组').click()
  await dialog.getByLabel('分组名称').fill('我的简报')
  await button(dialog, '确定').click()
  await button(dialog, '保存导航').click()
  await page.reload()
  await layout(page)
}

async function layout(page) {
  const pinned = group(page, '我的简报')
  await pinned.getByRole('link', { name: '用量简报', exact: true }).waitFor()
  assert.deepEqual(await pinned.getByRole('link').evaluateAll(links => links.map(link => link.ariaLabel)), ['用量简报', '简报帮助'])
  assert.equal(await link(page, '阅读用量简报').count(), 0)
}

async function pure(machine) {
  const { page } = machine
  const quota = sample('rust-quota')
  step('Pure Rust both in an isolated page and through a schema form')
  await activate(machine, quota)
  await link(page, '离线额度试算').click()
  await page.setViewportSize({ width: 360, height: 800 })
  await page.emulateMedia({ colorScheme: 'dark' })
  assert.deepEqual(await frameQuery(page, '试算'), ['6', '是'])
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
  assert(await frame(page).locator('body').evaluate(el => el.scrollWidth <= el.ownerDocument.documentElement.clientWidth))
  await button(panel(page), '使用宿主表单').click()
  for (const [name, value] of Object.entries({ limit: '12', used: '4', requested: '9' }))
    await panel(page).locator('input[name="' + name + '"]').fill(value)
  await button(panel(page), '查询').click()
  await panel(page).getByText('8', { exact: true }).waitFor()
  await panel(page).getByText('否', { exact: true }).waitFor()
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
  await page.setViewportSize({ width: 1440, height: 990 })
  await page.emulateMedia({ colorScheme: 'light' })
  await open(page, '已登记插件')
  await toggle(page, machine.host, quota, quota.manifest.components[0], false)
  await closeManagement(page)
  await missing(page).waitFor()
  await open(page, '已登记插件')
  await toggle(page, machine.host, quota, quota.manifest.components[0], true)
  await closeManagement(page)
  await button(frame(page), '试算').waitFor()
  assert.deepEqual(await frame(page).locator('output').allTextContents(), ['未读取', '未读取'])

  step('Pure TypeScript both in an isolated page and through a schema form')
  await activate(machine, sample('cordis-minimal'))
  await link(page, '已保存请求数').click()
  assert.deepEqual(await frameQuery(page, '读取请求数'), ['0'])
  await button(panel(page), '使用宿主表单').click()
  await button(panel(page), '查询').click()
  await panel(page).getByText('0', { exact: true }).waitFor()
  await link(page, '数据来源').click()
  await button(panel(page), '查询').click()
  await panel(page).getByText(/brief.show reads the saved request count/).waitFor()
}

async function write(page, host, commands) {
  const before = commands.length
  const count = changes(host).length
  await link(page, writer).click()
  const next = button(frame(page), '前往宿主预演')
  await next.waitFor()
  assert.equal(commands.length, before)
  for (const cancel of [true, false]) {
    if (cancel) await page.setViewportSize({ width: 360, height: 800 })
    await next.click()
    const report = approval(page).getByRole('region', { name: '插件报告' })
    await report.getByText(/插件说明/).waitFor()
    assert.equal(await report.locator('b').count(), 0)
    assert(await approval(page).evaluate(el => el.scrollWidth <= el.clientWidth + 1))
    assert.equal(changes(host).length, count)
    await review(page, { expected: ['demo-page', 'example.record', 'demo-writer', '插件报告'], cancel })
    if (cancel) await page.setViewportSize({ width: 1440, height: 990 })
    assert.equal(changes(host).length, count + (cancel ? 0 : 1))
  }
  assert.equal(changes(host).at(-1), '3')
  assert.deepEqual(commands.slice(before), [['preview', 'plugins.page_write'], ['preview', 'plugins.page_write']])
  await next.waitFor()
  for (const context of [page, frame(page)]) assert(!(await context.locator('body').innerText()).includes('PRIVATE-APPLY-RESULT'))
}

// Chromium stays focused under browser automation. Exercise the same
// close-and-recheck path using a target-local, real offline event, then fail
// the new directory receipt without modifying the product's authorization.
async function disconnect(page, commands) {
  step('Discard the frame offline and fail closed on an unavailable new directory')
  const before = commands.length
  const cdp = await page.context().newCDPSession(page)
  const endpoint = '**/api/v1/management'
  const directory = request => new URL(request.url()).pathname === '/api/v1/management' &&
    request.postDataJSON()?.command?.action === 'plugins.pages'
  const reject = route => directory(route.request()) ? route.abort('failed') : route.fallback()
  const network = offline => cdp.send('Network.emulateNetworkConditions', {
    offline, latency: 0, downloadThroughput: -1, uploadThroughput: -1,
  })
  try {
    await cdp.send('Network.enable')
    await network(true)
    await page.locator('iframe').waitFor({ state: 'detached' })
    await page.route(endpoint, reject)
    const failed = page.waitForEvent('requestfailed', directory)
    await network(false)
    await failed
    await missing(page).waitFor()
    assert.equal(await panel(page).count(), 0)
    assert.equal(await link(page, '离线额度试算').count(), 0)
    await page.unroute(endpoint, reject)
    // The regular directory poll recovers without retrying the business read.
    await button(frame(page), '试算').waitFor({ timeout: 25_000 })
    assert.deepEqual(await frame(page).locator('output').allTextContents(), ['未读取', '未读取'])
    assert.equal(commands.length, before)
  } finally {
    await cdp.detach()
  }
}

async function delegation(hub, node, commands) {
  const { page } = hub
  step('Delegate reads without writes and save an independent node layout')
  await pairConsoles(hub, node, ['plugins.pages', 'plugins.read'])
  // Inspect the issued directory as well as the menu. A read-only
  // delegation must not receive a hidden writer in the directory payload.
  const [response] = await Promise.all([
    page.waitForResponse(async response => {
      if (new URL(response.url()).pathname !== '/api/v1/management' || !response.ok() ||
          response.request().postDataJSON()?.command?.action !== 'plugins.pages') return false
      return (await response.json()).result?.entries?.some(item => item.capability === 'quota.check')
    }),
    switchTarget(page, node.name),
  ])
  const entries = (await response.json()).result.entries
  assert(entries.every(item => item.effect === 'read'))
  await link(page, '离线额度试算').click()
  assert.equal(await group(page, '我的简报').count(), 0)
  assert.equal(await link(page, writer).count(), 0)
  assert.deepEqual(await frameQuery(page, '试算'), ['6', '是'])
  await disconnect(page, commands)
  const dialog = page.getByRole('dialog')
  await button(page, '整理导航').click()
  await dialog.locator('.nav-category-list').getByRole('button', { name: /扩展/ }).click()
  await button(dialog, '重命名分组').click()
  await dialog.getByLabel('分组名称').fill('节点独立布局')
  await button(dialog, '确定').click()
  await button(dialog, '保存导航').click()
  const before = commands.length
  await page.reload()
  await button(page, '切换节点，当前 ' + hub.name).waitFor()
  await layout(page)
  await missing(page).waitFor()
  await switchTarget(page, node.name)
  await group(page, '节点独立布局').getByRole('link', { name: '离线额度试算' }).waitFor()
  await button(frame(page), '试算').waitFor()
  assert.equal(commands.length, before)

  async function delegate(read, write) {
    await openPairing(node.page)
    await selectPermission(node.page, 'plugins.page_write', write)
    await selectPermission(node.page, 'plugins.pages', read)
    await button(management(node.page), '预览委托变更').click()
    await review(node.page, { expected: ['plugins.read'] })
    await closeManagement(node.page)
    await page.bringToFront()
  }
  step('Observe passive revocation and reauthorization without manual refresh')
  // The dashboard polls the directory every 15s and discovery every 30s.
  // Observe a real denial, not just a temporary absence during a tab switch.
  await Promise.all([
    page.waitForResponse(async response => {
      if (new URL(response.url()).pathname !== '/api/v1/management') return false
      const { command } = response.request().postDataJSON()
      if (command.action === 'plugins.pages') return response.status() === 403
      if (command.type !== 'discover' || !response.ok()) return false
      return (await response.json()).actions.some(action => action.id === 'plugins.pages' && !action.allowed)
    }, { timeout: 38_000 }),
    delegate(false, false),
  ])
  await missing(page).waitFor()
  assert.equal(await page.locator('iframe').count(), 0)
  assert.equal(await link(page, '已保存请求数').count(), 0)
  assert.equal(await button(page, '打开插件与套件').count(), 0)
  await delegate(true, true)
  await button(frame(page), '试算').waitFor({ timeout: 38_000 })
  await link(page, writer).waitFor()
  assert.equal(commands.length, before)
  await write(page, node.host, commands)
  await switchTarget(page, hub.name)
  await layout(page)
  await missing(page).waitFor()
  assert.equal(await page.locator('iframe').count(), 0)
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
try {
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width: 1440, height: 990 } })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  context.on('serviceworker', () => errors.push('Unexpected service worker'))
  await context.route('**/*', route => {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
    errors.push('Unexpected external request')
    return route.abort()
  })
  const hub = await prepareConsole(context, { name: 'Page hub', role: 'hub', env })
  try {
    const commands = observe(hub.page)
    await brief(hub, commands)
    step('Persist a custom group, rename, hidden item and sort order')
    await organize(hub.page)
    const node = await prepareConsole(context, { name: 'Page node', env })
    try {
      await pure(node)
      await activate(node, writingPackage(node.host))
      step('Only an explicit host confirmation may apply a page write')
      await write(node.page, node.host, observe(node.page))
      await delegation(hub, node, commands)
    } finally {
      await node.close()
    }
  } finally {
    await hub.close()
  }
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await browser.close()
}
