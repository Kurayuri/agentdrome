// Responsive navigation and entry points on a real, disposable administrator
// session. A shortcut may select the topic but must not submit an old form.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, prepareConsole, review } from './pairing-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
const machine = await prepareConsole(context, { role: 'standalone', name: 'Local test' })
const { host, page } = machine
const errors = []
const actions = []
page.on('pageerror', error => errors.push(error.name))
page.on('request', request => {
  const path = new URL(request.url()).pathname
  if (path.endsWith('/confirm')) errors.push('unexpected legacy confirmation')
  if (path.endsWith('/management')) {
    const type = request.postDataJSON().command.type
    if (!['discover', 'query', 'get', 'list'].includes(type)) actions.push(type)
  }
})

async function screenshot(name) {
  const dir = process.env.AGENTDROME_TEST_CAPTURE
  if (dir) await page.screenshot({ path: join(dir, 'management-' + name + '.png') })
}

const center = management(page)
const menu = center.getByRole('group', { name: '管理功能', exact: true })
async function check(name) {
  const current = button(menu, name)
  await current.waitFor()
  assert.equal(await current.getAttribute('aria-pressed'), 'true')
  assert(await current.evaluate(el => {
    const box = el.getBoundingClientRect()
    const scroller = el.closest('.management-links').getBoundingClientRect()
    return box.top >= scroller.top - 1 && box.bottom <= scroller.bottom + 1 &&
      box.left >= scroller.left - 1 && box.right <= scroller.right + 1
  }), 'Active navigation button must be fully visible')
  assert(await center.evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight + 1))
}

try {
  await page.goto(host.origin + '/#settings')
  await button(page, '调整采集计划').click()
  await button(center, '预览采集计划').waitFor()
  await check('采集计划')
  await screenshot('desktop')
  await closeManagement(page)
  await page.setViewportSize({ width: 360, height: 780 })
  await page.getByRole('region', { name: '本机模型探测' }).getByRole('button').click()
  await button(center, '检查已有配额窗口').waitFor()
  await check('检测与通知')
  await screenshot('compact')
  await closeManagement(page)
  await page.getByText('Linux 后台服务', { exact: true }).click()
  await button(page, '管理用户服务').click()
  await center.getByRole('region', { name: '业务进程' }).waitFor()
  await check('用户服务')
  await page.setViewportSize({ width: 690, height: 380 })
  await center.getByRole('combobox', { name: '跳转管理功能' }).selectOption('history')
  await center.getByLabel('操作 ID', { exact: true }).waitFor()
  await check('操作记录')
  await screenshot('landscape')
  assert.deepEqual(actions, [])
  await page.setViewportSize({ width: 360, height: 780 })
  await button(menu, '采集计划').click()
  await center.getByLabel('读取会话用量', { exact: true }).check()
  await button(center, '预览采集计划').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await screenshot('review')
  await review(page, { cancel: true })
  await center.getByText('预演已取消，未执行变更。').waitFor()
  assert.deepEqual(actions, ['preview', 'cancel'])
  assert.deepEqual(errors, [])
  console.log('PASS · Settings shortcuts, active links, desktop, mobile, landscape and cancelled review')
} finally {
  await machine.close()
  await browser.close()
}
