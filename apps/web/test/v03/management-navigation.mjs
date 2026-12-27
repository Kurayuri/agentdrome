// Responsive navigation and entry points on a real, disposable administrator
// session. A shortcut may select the topic but must not submit an old form.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, pairConsoles, prepareConsole, review, switchTarget } from './pairing-fixture.mjs'

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
const machine = await prepareConsole(context, { role: 'hub', name: 'Local test' })
let other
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

async function shortcut(route, title, name, inspect) {
  await page.goto(host.origin + '/#' + route)
  await button(page, title).click()
  await check(name)
  if (inspect) await inspect()
  await closeManagement(page)
}

try {
  await shortcut('nodes', '管理配对与委托', '配对与委托')
  await shortcut('agents', '管理受管实例', '受管实例')
  await shortcut('agents', '管理原生客户端', '原生客户端')
  await shortcut('accounts', '管理官方登录', '官方登录')
  await shortcut('accounts', '管理供应商与代理', '供应商与代理')
  await shortcut('accounts', '迁入 CC Switch 副本', '账号与分配', async () => {
    await button(center, '再次验证身份').click()
    await button(center, '迁入目录').click()
    await center.getByLabel('快照来源').selectOption('cc-switch')
    assert(await button(center, '核准暂存').isDisabled())
  })
  await shortcut('plugins', '管理插件与套件', '插件与套件')
  await shortcut('usage', '管理价格与重计价', '价格与重计价')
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
  await closeManagement(page)
  await page.setViewportSize({ width: 1280, height: 800 })
  other = await prepareConsole(context, { name: 'Remote test' })
  await pairConsoles(machine, other, ['collection.read'])
  await switchTarget(page, other.name)
  actions.length = 0
  await page.setViewportSize({ width: 360, height: 780 })
  const remote = async () => {
    assert((await center.innerText()).includes(other.name))
    assert.equal(await button(menu, '配对与委托').count(), 0)
  }
  await shortcut('reader', '管理会话与迁移', '会话与迁移', remote)
  await shortcut('projects', '管理项目配置', '项目配置', remote)
  await shortcut('accounts', '管理账号与分配', '账号与分配', async () => {
    await remote()
    await center.getByText('目标未委托此应用的账号目录读取或迁入权限。').waitFor()
    assert.equal(await button(center, '再次验证身份').count(), 0)
  })
  assert.deepEqual(actions, [])
  assert.deepEqual(errors, [])
  console.log('PASS · Targeted management shortcuts, desktop, mobile, landscape, cancelled review and limited remote grants')
} finally {
  await other?.close()
  await machine.close()
  await browser.close()
}
