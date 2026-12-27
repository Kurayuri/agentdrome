// C05 / U04. Run against an installed test build with Node 24 and the J03
// examples. All invocations, installations, grants and approvals use the UI.
import assert from 'node:assert/strict'
import { existsSync, mkdtempSync, readFileSync, rmSync, symlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button, loginAdmin } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'
import { card, discoveries, inspect, mutate, open, publish, upload } from './plugins-fixture.mjs'
import { approval, folder, inspect as inspectPackage, install, toggle } from './packages-ui.mjs'
import { until } from './services-fixture.mjs'
import { independent, probe } from './diagnostics-media.mjs'

const step = title => console.log('[diagnostics] ' + title)
const report = page => management(page).getByRole('region', { name: '运行诊断' })
const script = page => report(page).getByRole('article', { name: '脚本 example-brief' })
const retry = page => button(script(page), '预演手动重试')
const runtime = page => report(page).getByRole('article', { name: '运行时 Cordis' })
const counters = page => report(page).getByRole('article', { name: '插件调用 example-brief · Cordis' })

async function refresh(page) {
  const control = button(management(page), '重新检查')
  // A fast tab can still present the previous snapshot for one render before
  // the button becomes disabled. Wait for the actual read initiated by this click.
  const [response] = await Promise.all([
    page.waitForResponse(reply => reply.url().endsWith('/api/v1/management') &&
      reply.request().postDataJSON()?.command?.action === 'plugins.doctor'),
    control.click(),
  ])
  assert(response.ok())
  await control.and(page.locator(':enabled')).waitFor()
}

async function readStatus(page, label) {
  await until(async () => {
    await refresh(page)
    return script(page).getByText(label, { exact: true }).isVisible()
  }, 'Unobserved script state: ' + label)
}

async function counts(row, expected) {
  await row.waitFor()
  const values = await row.evaluate(node => Object.fromEntries([...node.querySelectorAll('dl > div')].map(el =>
    [el.querySelector('dt').innerText, el.querySelector('dd').innerText.replaceAll(',', '')])))
  for (const [key, value] of Object.entries(expected)) assert.equal(values[key], String(value), key)
  if (expected.成功 || expected.失败) assert.match(values.平均耗时, /^\d+ μs$/)
  else assert.equal(values.平均耗时, '—')
  return values
}

async function both(page, expected) {
  assert.deepEqual(await counts(runtime(page), expected), await counts(counters(page), expected))
}

async function invoke(page, capability = 'brief.help') {
  await page.bringToFront()
  if (await management(page).isVisible()) await closeManagement(page)
  await page.keyboard.press('Control+k')
  await page.getByRole('searchbox', { name: '搜索可用能力' }).fill(capability)
  await page.getByRole('dialog', { name: '快速操作' }).getByText(capability, { exact: true }).first().click()
  const panel = page.getByRole('dialog')
  await button(panel, '查询').click()
  return panel
}

async function success(panel, message = 'synthetic-result') {
  await panel.getByText(message, { exact: false }).first().waitFor()
  await button(panel, '关闭窗口').click()
}

async function enable(target, item) {
  const { page, host } = target
  await open(page, '目录包')
  await install(page, host, item, await inspectPackage(page, item, folder(page, 'script')))
  await toggle(page, host, item, item.manifest.components[0], true)
  await closeManagement(page)
}

async function freshAdmin(page) {
  if (await management(page).isVisible()) await closeManagement(page)
  await button(page, '登录与权限').click()
  await button(page.getByRole('dialog', { name: '登录与权限' }), '退出登录').click()
  await loginAdmin(page)
}

async function recovery(context) {
  const machines = []
  try {
    const env = { AGENTDROME_NODE_BIN: process.execPath }
    const hub = await prepareConsole(context, { name: 'Diagnostics', role: 'hub', env })
    machines.push(hub)
    const target = await prepareConsole(context, { name: 'Test node', role: 'node', env })
    machines.push(target)
    const { page } = hub
    const { item, mode, events } = probe(target.host)
    const other = independent()
    const read = join(target.host.state, 'other-calls')
    step('Install an independent process and a Cordis worker on a disposable node')
    await open(target.page)
    await upload(target.page, other)
    await inspect(target.page, other)
    await publish(target.page, other)
    await mutate(target.page, other, '启用插件')
    await enable(target, item)
    await pairConsoles(hub, target, ['plugins.read', 'plugins.retry'])
    await switchTarget(page, target.name)
    await open(page, '检查插件')
    await readStatus(page, '已就绪')
    const initial = events('boot')
    assert(initial.length > 0)
    await refresh(page)
    assert.deepEqual(events('boot'), initial)
    assert.deepEqual(events('called'), [])
    assert(!existsSync(read))
    assert.deepEqual(discoveries(target.host), ['other-reader 1'])
    await counts(runtime(page), { 调用: 0, 活动: 0, 成功: 0, 失败: 0, 重启: 0 })

    step('Observe one active call without triggering execution from diagnostics')
    mode('hold')
    const held = await invoke(target.page)
    await until(() => events('called').length === 1, 'The held read did not begin')
    await refresh(page)
    await both(page, { 调用: 1, 活动: 1, 成功: 0, 失败: 0, 重启: 0 })
    mode('ready')
    await success(held)
    await refresh(page)
    await both(page, { 调用: 1, 活动: 0, 成功: 1, 失败: 0, 重启: 0 })

    step('Crash the isolated worker, observe 1/2/4 second backoff, then a pause')
    mode('crash')
    const failure = await invoke(target.page)
    await failure.getByRole('alert').first().waitFor()
    await button(failure, '取消').click()
    await readStatus(page, '等待自动重启')
    assert.equal(await retry(page).count(), 0)
    await success(await invoke(target.page, 'health.read'), 'other-result')
    await readStatus(page, '已暂停')
    await script(page).getByText(/已自动重试 3 次/).waitFor()
    const attempts = events('boot').slice(initial.length)
    assert.equal(attempts.length, 3)
    const prior = [events('called')[1], ...attempts]
    for (const [i, delay] of [1000, 2000, 4000].entries())
      assert(attempts[i] >= prior[i] + delay - 80, 'The automatic retry ran before its deadline')
    assert(!(await report(page).innerText()).includes('private-diagnostic-output'))
    await both(page, { 调用: 2, 活动: 0, 成功: 1, 失败: 1, 重启: 0 })
    await counters(page).getByText('最近错误 · 不可用').waitFor()
    await counts(report(page).getByRole('article', { name: '插件调用 other-reader · 进程 v1' }),
      { 调用: 1, 活动: 0, 成功: 1, 失败: 0, 重启: 0 })
    assert.equal(readFileSync(read, 'utf8'), 'read\n')
    assert.equal(events('called').length, 2)

    step('Cancel, invalidate an earlier generation, then perform one approved recovery')
    mode('ready')
    await retry(page).click()
    await review(page, { cancel: true, expected: ['example-brief', '已暂停', '3 次'] })
    await retry(page).click()
    await approval(page).waitFor()
    await open(target.page, '已登记插件')
    await mutate(target.page, other, '停用插件')
    await button(card(target.page, other), '启用插件').waitFor()
    await page.bringToFront()
    await review(page, { expected: ['example-brief'] })
    await management(page).getByText(/操作未完成|已变化/).first().waitFor()
    await readStatus(page, '已暂停')
    assert.deepEqual(events('boot'), [...initial, ...attempts])
    await page.setViewportSize({ width: 360, height: 800 })
    await page.emulateMedia({ colorScheme: 'dark' })
    assert(await management(page).evaluate(el =>
      [el, ...el.querySelectorAll('.management-body, .run-diagnostics, .diag-worker, .diag-counter')]
        .every(section => section.scrollWidth <= section.clientWidth + 1)), 'Diagnostics overflow the mobile dialog')
    await retry(page).click()
    await review(page, { expected: ['example-brief', '已暂停'] })
    await readStatus(page, '已就绪')
    await both(page, { 调用: 2, 活动: 0, 成功: 1, 失败: 1, 重启: 1 })
    assert.equal(events('boot').length, initial.length + 4)
    assert.equal(events('called').length, 2)
    await success(await invoke(target.page))
    await refresh(page)
    await both(page, { 调用: 3, 活动: 0, 成功: 2, 失败: 1, 重启: 1 })
    assert.equal(events('called').length, 3)
    assert.deepEqual(discoveries(target.host), ['other-reader 1'])
    assert.equal(readFileSync(read, 'utf8'), 'read\n')
  } finally {
    await Promise.allSettled(machines.map(machine => machine.close()))
  }
}

async function noNode(context) {
  const dir = mkdtempSync(join(tmpdir(), 'diagnostics-node-'))
  const path = join(dir, 'node')
  try {
    const target = await prepareConsole(context, { name: 'Missing runtime', role: 'standalone',
      env: { AGENTDROME_NODE_BIN: path } })
    try {
      const { page, host } = target
      const { item, events } = probe(host)
      step('Repair a missing runtime without an implicit retry, then verify using the passkey')
      await enable(target, item)
      await freshAdmin(page)
      await open(page, '检查插件')
      await readStatus(page, '等待运行时')
      await script(page).getByText('最近错误 · 缺少 Node.js').waitFor()
      symlinkSync(process.execPath, path)
      await refresh(page)
      assert.deepEqual(events('boot'), [])
      await retry(page).click()
      await button(approval(page), '再次验证').waitFor()
      await review(page, { expected: ['example-brief', '等待运行时'] })
      await readStatus(page, '已就绪')
      assert.equal(events('boot').length, 1)
      await both(page, { 调用: 0, 活动: 0, 成功: 0, 失败: 0, 重启: 1 })
      await success(await invoke(page))
      assert.equal(events('called').length, 1)
    } finally {
      await target.close()
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

const suites = { recovery, runtime: noNode }
const only = process.argv[2]?.match(/^--only=([a-z]+)$/)?.[1]
assert(process.argv.length === 2 || (process.argv.length === 3 && Object.hasOwn(suites, only)), 'Unknown diagnostics suite')
const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', event => errors.push(event.error().name))
  await context.route('**/*', route => {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
    errors.push('Unexpected external request')
    return route.abort()
  })
  for (const name of only ? [only] : Object.keys(suites)) await suites[name](context)
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  await browser.close()
}
