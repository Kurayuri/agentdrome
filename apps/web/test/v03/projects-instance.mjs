// W12 and B13 through the actual delegated UI. Only the workspace root and
// synthetic sign-in client are fixtures. Read saved recipes independently.
import assert from 'node:assert/strict'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { openCatalog } from './acceptance/accounts-fixture.mjs'
import { openHandoff } from './handoff-fixture.mjs'
import { button } from './identity-fixture.mjs'
import { bindLogin, calls, installLogins } from './login-fixture.mjs'
import {
  closeManagement, management, openPairing, pairConsoles, prepareConsole, review, selectPermission, switchTarget,
} from './pairing-fixture.mjs'

async function definitions(page) {
  const panel = await openHandoff(page)
  await button(panel, 'v1 启动定义').click()
  await button(panel, '核对启动定义').click()
  return panel
}

async function create(panel, page, name, workspace) {
  const form = panel.getByRole('form', { name: '添加 v1 启动定义' })
  await form.getByLabel('定义名称').fill(name)
  await form.getByLabel('受管工作目录').selectOption(workspace)
  await button(form, '预演添加定义').click()
  await review(page, { expected: [name, workspace], privateText: root })
  await button(panel, '核对启动定义').click()
  const record = panel.getByRole('article', { name: '启动定义 ' + name, exact: true })
  await record.waitFor()
  return (await record.locator('small').innerText()).split(' · ')[0]
}

async function projects(page) {
  const panel = await openCatalog(page, '项目配置')
  await button(panel, '工作区组合').click()
  await panel.getByLabel('工作区范围').waitFor()
  return panel
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const root = mkdtempSync(join(tmpdir(), 'agentdrome-projects-'))
let hub, node
try {
  for (const dir of ['alpha', 'beta']) mkdirSync(join(root, dir), { mode: 0o700 })
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  hub = await prepareConsole(context, { role: 'hub', name: 'Projects hub' })
  node = await prepareConsole(context, { name: 'Projects node', env: { AGENTDROME_WORKSPACE_ROOT: root } })
  installLogins(node.host)
  const read = 'handoff.definitions.read:codex'
  await pairConsoles(hub, node, [
    'login.read', 'login.manage', read, 'handoff.definitions.write:codex', 'projects.read:codex', 'projects.edit:codex',
  ])
  const { page } = hub
  await switchTarget(page, node.name)
  await bindLogin(page, node.host, 'Projects account')
  console.log('B13 · 在两台控制台登记独立启动定义')
  const owned = await definitions(page)
  const id = await create(owned, page, 'Alpha primary', 'alpha')
  await create(owned, page, 'Alpha secondary', 'alpha')
  await create(owned, page, 'Beta only', 'beta')
  const local = await definitions(node.page)
  await create(local, node.page, 'Node only', 'alpha')
  const initial = calls(node.host)
  const file = join(node.host.state, 'data/projects/projects-codex.json')
  assert(!existsSync(file))
  await page.bringToFront()
  const panel = await projects(page)
  const choice = name => panel.getByRole('checkbox', { name: new RegExp(name) })
  const workspace = panel.getByLabel('工作区范围')
  const save = button(panel, '核对并保存引用')
  await button(panel, '新建组合').click()
  assert.equal(await choice('受管实例').count(), 0)
  await button(panel, '关闭编辑器').click()
  await workspace.selectOption('alpha')
  await button(panel, '新建组合').click()
  await choice('Alpha primary').check()
  await choice('Alpha secondary').check()
  assert(!await choice('Alpha primary').isChecked())
  assert.equal(await choice('Beta only|Node only').count(), 0)
  await save.click()
  await review(page, { expected: ['Alpha secondary', 'alpha'], privateText: root, cancel: true })
  assert(!existsSync(file))
  console.log('B13 · 删除待确认的定义，拒绝原预演')
  await save.click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  await node.page.bringToFront()
  const removed = local.getByRole('article', { name: '启动定义 Alpha secondary' })
  await button(removed, '移除定义').click()
  await review(node.page, { expected: ['Alpha secondary'], privateText: root })
  await page.bringToFront()
  await review(page, { expected: ['Alpha secondary'], privateText: root })
  await management(page).getByText(/操作未完成/).waitFor()
  assert(!existsSync(file))
  await closeManagement(page)
  await projects(page)
  await workspace.selectOption('alpha')
  await button(panel, '新建组合').click()
  await choice('Alpha primary').check()
  assert.equal(await choice('Alpha secondary').count(), 0)
  await save.click()
  await review(page, { expected: ['Alpha primary', 'alpha', 'projects.edit'], privateText: root })
  await button(panel, '核对组合').click()
  const result = panel.getByRole('region', { name: '核对组合' })
  await result.getByText(/显式选择该实例/).waitFor()
  assert.equal(await result.getByRole('checkbox').count(), 0)
  assert(!(await result.innerText()).includes(root))
  const recipe = () => JSON.parse(readFileSync(file, 'utf8')).recipes[0]
  assert.equal(recipe().project.path, join(root, 'alpha'))
  assert.deepEqual(recipe().items, [{ kind: 'instance', id, revision: 1 }])
  console.log('B13 · 撤销定义读取权限，保留已有引用')
  await closeManagement(page)
  await openPairing(node.page)
  await selectPermission(node.page, read, false)
  await button(management(node.page), '预览委托变更').click()
  await review(node.page)
  await page.bringToFront()
  await projects(page)
  await workspace.selectOption('alpha')
  await button(panel, '编辑组合').click()
  await panel.getByText(/选择受管实例需委托/).waitFor()
  assert.equal(await choice('Alpha primary').count(), 0)
  assert(await choice(id).isChecked())
  await panel.getByLabel('继承全局组合').uncheck()
  await save.click()
  await review(page, { expected: [id, 'projects.edit'], privateText: 'Alpha primary' })
  await button(panel, '编辑组合').waitFor()
  assert.deepEqual(recipe().items, [{ kind: 'instance', id, revision: 1 }])
  assert.equal(recipe().inherit, false)
  assert.deepEqual(calls(node.host), initial)
  assert.deepEqual(errors, [])
  console.log('B13 · 实例引用与目录、权限、确认时效核对通过')
} finally {
  await node?.close()
  await hub?.close()
  await browser.close()
  rmSync(root, { recursive: true, force: true })
}
