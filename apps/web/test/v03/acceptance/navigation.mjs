// User-visible changes only. The same layout editor is used locally and on
// the selected node, while the browser stores a separate preference per host.
import assert from 'node:assert/strict'
import { verifyNodeLayouts } from '../../navigation-browser.mjs'
import { button } from '../identity-fixture.mjs'
import { calls as login } from '../login-fixture.mjs'
import { calls as quota, state } from '../operations-fixture.mjs'

async function edit(page) {
  const dialog = page.getByRole('dialog')
  const rail = page.getByRole('navigation')
  const group = name => dialog.locator('.nav-category-list').getByRole('button', { name: new RegExp(name) })
  const link = name => rail.getByRole('link', { name, exact: true })
  await button(page, '整理导航').click()
  await button(dialog, '新建分组').click()
  await dialog.getByLabel('分组名称').fill('测试常用')
  await button(dialog, '创建').click()
  await group('网关').click()
  await dialog.getByLabel('本机代理的分组').selectOption({ label: '测试常用' })
  await group('数据').click()
  await dialog.getByLabel('分析看板的分组').selectOption({ label: '测试常用' })
  await button(dialog, '上移分析看板').click()
  await button(dialog, '隐藏本机代理').click()
  await button(dialog, '保存导航').click()
  await page.reload()
  const pinned = rail.getByRole('group', { name: '测试常用' })
  await pinned.getByRole('link', { name: '分析看板' }).waitFor()
  assert.equal(await link('本机代理').count(), 0)
  await page.keyboard.press('Control+k')
  await button(dialog, '页面').click()
  await dialog.getByRole('searchbox', { name: '搜索导航页面' }).fill('测试常用 proxy')
  await dialog.getByText('未找到可见页面').waitFor()
  await page.keyboard.press('Escape')
  await button(page, '整理导航').click()
  await group('测试常用').click()
  await button(dialog, '显示本机代理').click()
  await button(dialog, '保存导航').click()
  await link('本机代理').waitFor()
  assert.deepEqual(await pinned.getByRole('link').allTextContents(), ['分析看板', '本机代理'])
  await button(page, '整理导航').click()
  await button(dialog, '恢复默认').click()
  await button(dialog, '保存导航').click()
  await pinned.waitFor({ state: 'hidden' })
}

export async function run(ctx) {
  const { page, hub, target, other, host, evidence } = ctx
  const counters = () => [login(host).length, quota(host), state(host).jobs.length, ctx.development?.server.calls.length]
  const before = counters()
  await ctx.go(hub)
  await page.goto(hub.host.origin + '/#overview')
  await edit(page)
  await verifyNodeLayouts({
    page, modal: page.getByRole('dialog'), local: hub.name, remote: target.name,
    button: (name, scope = page) => button(scope, name),
    capture: async () => assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)),
  })
  evidence('A10', '分组、隐藏、排序与恢复按节点保存', '隐藏后快速搜索无结果，重新显示后位置不变，中心与甲的布局独立跨刷新保留', hub)
  for (const machine of [target, other]) {
    const row = page.getByRole('row').filter({ hasText: machine.name })
    await row.getByText('实时', { exact: true }).waitFor()
  }
  assert.deepEqual(counters(), before)
  evidence('A04', '刷新只查询在线观测', '中心显示甲乙实时状态，登录、配额、采集任务和上游次数保持不变', hub)
}
