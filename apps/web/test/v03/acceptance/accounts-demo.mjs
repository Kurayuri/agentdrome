// The optional example has its own synthetic state. Installation, activation,
// reading a pinned version and changing that state are distinct UI choices.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { install } from '../handoff-fixture.mjs'
import { inspect as discover, mutate, open, publish, upload } from '../plugins-fixture.mjs'
import { accounts, openCatalog } from './accounts-fixture.mjs'
import { inspect, root } from './evidence.mjs'

const demo = 'delegation-demo'
const file = 'data/delegation-demo/demo.sqlite3'
const history = host => inspect(host, file, 'SELECT event FROM audit ORDER BY revision').map(v => JSON.parse(v.event))

export const demoGrants = ['demo.read', 'demo.manage', 'plugins.read', 'plugins.upload', 'plugins.execute',
  'plugins.install', 'plugins.lifecycle', 'plugins.uninstall']

export async function exercise(ctx) {
  const { page, host, target, hub } = ctx
  const directory = () => existsSync(join(host.state, 'data/accounts/accounts.sqlite3')) ? accounts(host) : []
  const before = directory()
  const select = async () => {
    const panel = await openCatalog(page)
    await button(panel, '委托演练').click()
    assert.equal(await panel.getByLabel('目标应用').count(), 0)
    assert.equal(await button(panel, '中心分配').count(), 0)
    return panel.getByRole('region', { name: '离线模拟委托' })
  }
  const panel = await select()
  await panel.getByText(/目标尚未启用 delegation-demo/).waitFor()
  await closeManagement(page)
  const program = await install(page, demo)
  await mutate(page, program, '启用插件')
  await closeManagement(page)
  await select()
  await panel.getByText(new RegExp(program.sha256)).waitFor()
  assert(!existsSync(join(host.state, file)))
  await button(panel, '读取演练状态').click()
  const verify = button(panel, '再次验证身份')
  if (await verify.isVisible()) await verify.click()
  const revision = n => panel.getByText(new RegExp('^修订 ' + n + ' · ')).first()
  await revision(0).waitFor()
  const perform = async (name, n, cancel = false) => {
    await button(panel, name).click()
    await review(page, { cancel, expected: [target.name, program.sha256, 'demo.manage'] })
    await revision(n).waitFor()
  }
  await perform('签发模拟委托', 0, true)
  assert(!existsSync(join(host.state, file)))
  await perform('签发模拟委托', 1)
  await panel.getByLabel('演练范围').selectOption('demo.usage')
  await perform('试用所选范围', 2)
  await panel.getByText('已拒绝 · 超出范围').waitFor()
  await panel.getByLabel('演练范围').selectOption('demo.profile')
  await perform('试用所选范围', 3)
  await panel.getByText('已允许 · 演练用户').waitFor()
  await perform('模拟断开', 4)
  await perform('撤销模拟委托', 5)
  await panel.getByText(/模拟重连后需再次确认撤销/).waitFor()
  assert(await button(panel, '签发模拟委托').isDisabled())
  await perform('模拟重连', 6)
  await perform('撤销模拟委托', 7)
  await perform('试用所选范围', 8)
  await panel.getByText('已拒绝 · 已撤销').waitFor()
  await button(panel, '演练历史').click()
  await panel.getByText(/修订 2 · 试用 · 超出范围/).waitFor()
  const events = history(host)
  assert.equal(events.length, 8)
  assert.deepEqual(events.filter(e => e.action === 'delegation.exercise').map(e => e.decision),
    ['wrong_scope', 'active', 'revoked'])
  assert.equal(events[4].revocation, 'unconfirmed')
  assert.equal(events[6].revocation, 'confirmed')
  assert.deepEqual(directory(), before)
  assert(!existsSync(join(hub.host.state, file)))
  await closeManagement(page)
  await open(page, '已登记插件')
  await mutate(page, program, '停用插件')
  await mutate(page, program, '卸载插件')
  await closeManagement(page)
  ctx.evidence('B04', '只在明确授权的目标核准并演练可选插件',
    '未启用状态不可执行，取消后没有记录。目标演练库准确记录八次动作，拒绝超范围、离线撤销待确认、重连确认后拒绝，实际账号未改变')
}

export async function topology(ctx, privateIds) {
  const { page, hub, target } = ctx
  const buffer = readFileSync(join(root, 'examples/topology-view/plugin.py'))
  const item = { manifest: { id: 'topology-view', requires: [] }, sha256: createHash('sha256').update(buffer).digest('hex'),
    file: { name: 'topology-view.py', mimeType: 'application/octet-stream', buffer } }
  await ctx.go(hub)
  await open(page)
  await upload(page, item)
  await discover(page, item)
  await publish(page, item)
  await mutate(page, item, '启用插件')
  await closeManagement(page)
  let calls = 0
  const watch = request => {
    if (request.url().endsWith('/api/v1/invoke') && request.postDataJSON()?.capability === 'topology.layout') calls++
  }
  page.on('request', watch)
  try {
    await page.getByRole('navigation').locator('a[href="#accounts"]').click()
    const frame = page.locator('iframe[title="匿名设备关系图"]')
    await button(page, '设备关系图').click()
    assert.equal(await frame.count(), 0)
    await button(page, '取消').click()
    assert.equal(await frame.count(), 0)
    await button(page, '设备关系图').click()
    await button(page, '允许本次查看').click()
    const diagram = frame.contentFrame().getByRole('img')
    await diagram.waitFor()
    assert.equal(await frame.getAttribute('sandbox'), '')
    assert.equal(await frame.getAttribute('referrerpolicy'), 'no-referrer')
    // The fixture has exactly one hub account, one provider and one grant
    // expiring in an hour. The control device has no grant and is absent.
    const cards = diagram.locator('g[transform]')
    assert.equal(await cards.count(), 3)
    const labels = await cards.locator('text').allTextContents()
    assert.deepEqual(labels, ['账号 01', '1 个供应商', '供应商 01', '1 项设备授权', '设备 01', '在线 · 1 个账号'])
    const paths = diagram.locator('path')
    assert.equal(await paths.count(), 2)
    assert.equal(await paths.first().getAttribute('stroke-dasharray'), 'none')
    assert.equal(await paths.last().getAttribute('stroke-dasharray'), '6 4')
    const markup = await frame.getAttribute('srcdoc')
    assert(markup.includes("default-src 'none'"))
    assert(!/<(?:a|script|iframe|image|foreignObject|style|form)\b|https?:|javascript:|url\(/iu.test(markup))
    for (const name of [...privateIds, 'W16 中心账号', 'W16 中心路由', hub.name, target.name, hub.host.home, 'mock-key-'])
      assert(!markup.includes(name))
    await button(page, '撤销查看并关闭').click()
    await frame.waitFor({ state: 'detached' })
    assert.equal(calls, 0)
  } finally { page.off('request', watch) }
  await open(page, '已登记插件')
  await mutate(page, item, '停用插件')
  await mutate(page, item, '卸载插件')
  await closeManagement(page)
  ctx.evidence('B04', '核准查看中心匿名拓扑并撤销', '账号、供应商和已授权设备各一项，图中两条连线与限时授权相符。沙盒无真实名称和标识，不调用布局插件，取消不显示，撤销后移除', hub)
}
