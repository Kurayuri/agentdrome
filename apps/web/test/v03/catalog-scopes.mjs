// The shared catalog needs both applications. The native installation
// inspector is independent of process discovery or process control.
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { openCatalog } from './acceptance/accounts-fixture.mjs'
import { button } from './identity-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'

async function shared(page, enabled) {
  const panel = await openCatalog(page, '项目配置')
  const check = async label => {
    const control = button(panel, label)
    await control.waitFor()
    assert.equal(await control.isEnabled(), enabled, label)
  }
  await button(panel, 'MCP 服务').click()
  await check('登记服务')
  await button(panel, '技能与提示词').click()
  await check('新建模板')
  await check('导入本机模板')
  return panel
}

async function change(node, enabled) {
  await openPairing(node.page)
  await selectPermission(node.page, 'projects.shared:agy', enabled)
  await button(management(node.page), '预览委托变更').click()
  await review(node.page)
  await closeManagement(node.page)
}

async function inspection(page) {
  const panel = await openCatalog(page, '原生客户端')
  const missing = panel.getByText('目标未委托此原生实例的状态读取。')
  await missing.waitFor()
  assert.equal(await button(panel, '检查共享配置').count(), 0)
  await panel.getByLabel('目标应用').selectOption('agy')
  await button(panel, '检查共享配置').waitFor()
  assert(await missing.isVisible())
  assert.equal(await button(panel, '预演启动').count(), 0)
  await button(panel, '核验本机安装').click()
  for (const name of ['预演联网检查', '预演安装稳定版', '预演回退版本']) {
    await button(panel, name).waitFor()
    assert(await button(panel, name).isDisabled())
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
let hub, node
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  hub = await prepareConsole(context, { role: 'hub', name: 'Catalog hub' })
  node = await prepareConsole(context, { name: 'Catalog target' })
  await pairConsoles(hub, node, [
    'projects.read:codex', 'projects.content:codex', 'projects.shared:codex', 'native.inspect:agy',
  ])
  const { page } = hub
  await switchTarget(page, node.name)
  await inspection(page)
  await shared(page, false)
  await closeManagement(page)
  await change(node, true)
  await page.bringToFront()
  const panel = await shared(page, true)
  await button(panel, '新建模板').click()
  await panel.getByLabel('模板 ID').fill('scope-check')
  await panel.getByLabel('Markdown 正文').fill('Shared template')
  await button(panel, '预演模板变更').click()
  await review(page, { expected: ['scope-check', 'projects.shared'], cancel: true })
  assert(!existsSync(join(node.host.state, 'data/resources/catalog.json')))
  await button(panel, 'MCP 服务').click()
  await button(panel, '登记服务').click()
  await panel.getByLabel('服务 ID').fill('scope-check')
  await panel.getByLabel('MCP 服务地址').fill('https://docs.example.invalid/mcp')
  await button(panel, '预演登记').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await change(node, false)
  await page.bringToFront()
  await review(page, { expected: ['scope-check', 'projects.shared'] })
  const failure = management(page).getByRole('alert').filter({ hasText: /操作 ID|操作记录/ })
  await failure.waitFor()
  assert(!/结果未知/.test(await failure.innerText()))
  assert(!existsSync(join(node.host.state, 'data/mcp/catalog.json')))
  await closeManagement(page)
  await shared(page, false)
  assert.deepEqual(errors, [])
  console.log('B05 与 B13 · 单独核验安装、双应用授权、撤权后旧预演拒绝均通过')
} finally {
  await node?.close()
  await hub?.close()
  await browser.close()
}
