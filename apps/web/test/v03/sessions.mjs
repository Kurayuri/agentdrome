// W11. A real offline native graph is verified and forked under W07 policy.
// Faults change disposable source/restore files only, never host metadata.
import assert from 'node:assert/strict'
import { appendFileSync, existsSync, readFileSync, readdirSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { chromium } from 'playwright'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, openPairing, pairConsoles, prepareConsole, review,
  selectPermission, switchTarget } from './pairing-fixture.mjs'
import { account, bindLogin, chooseLogin, installLogins, openLogin } from './login-fixture.mjs'
import { clientScript, createInstance, instance, observations, openInstances, stopInstance } from './instances-fixture.mjs'
import { answer, cleared, index, inspect, message, openSessions, permit, read, source } from './sessions-fixture.mjs'

const step = message => console.log('[sessions] ' + message)
const modal = page => page.getByRole('dialog', { name: '核对管理操作' })
const name = 'Resume fixture'

async function limitToInstance(page, node) {
  const text = await instance(page, name).getByText(/^实例 [0-9a-f-]{36}$/).innerText()
  const id = text.split(' ')[1]
  await closeManagement(page)
  await openPairing(node.page)
  await selectPermission(node.page, 'instances.read', false)
  await selectPermission(node.page, 'instances.manage', false)
  for (const permission of ['instances.read', 'instances.control', 'sessions.resume']) {
    await selectPermission(node.page, permission + ':codex:' + id)
  }
  await button(management(node.page), '预览委托变更').click()
  await review(node.page, { expected: ['sessions.resume:codex:' + id] })
  await closeManagement(node.page)

  // The previous account selection was bound to the old grant revision.
  await openLogin(page)
  await button(account(page, 'Native session'), '回读身份').click()
  await review(page, { expected: ['Native session'] })
  await chooseLogin(page, 'Native session')
  await openInstances(page)
  await instance(page, name).waitFor()
  assert.equal(await button(management(page), '创建实例').count(), 0)
}
// Simulate a second local writer after approval and during client startup.
// Replace the synthetic file with an identical private file, changing inode
// without changing the digest, file name or declared length.
const client = clientScript({ setup: `
marker = root / 'replace-on-start'
if marker.exists():
    child = str(uuid.UUID(marker.read_text()))
    restored = root / 'state/data/session-migration/restored'
    original, = restored.glob('*/codex/sessions/**/rollout-*-'+child+'.jsonl')
    new = original.with_suffix('.replacement')
    new.write_bytes(original.read_bytes())
    new.chmod(0o600)
    new.replace(original)
    marker.unlink()` })

async function reader({ page, host }) {
  const panel = management(page)
  await openSessions(page)
  await permit(page)
  const article = await read(page)
  const downloaded = page.waitForEvent('download')
  await button(article, '导出 JSON').click()
  const exported = await downloaded
  const file = await exported.path()
  assert(readFileSync(file, 'utf8').includes(answer))
  await button(article, '归档').click()
  await review(page, { expected: ['sessions.edit'], privateText: message })
  await article.waitFor({ state: 'hidden' })
  await read(page, 'archived')
  await button(panel, '导入文本包').click()
  const dialog = page.getByRole('dialog', { name: '导入阅读副本' })
  await dialog.getByLabel('文本包').setInputFiles(file)
  await button(dialog, '预览导入').click()
  await review(page, { expected: ['sessions.edit'], privateText: answer })
  await article.waitFor({ state: 'hidden' })
  const imported = await read(page, 'imported')
  await button(imported, '隐藏副本').click()
  await review(page, { privateText: message })
  await article.waitFor({ state: 'hidden' })
  await read(page, 'hidden')
  await button(panel, '撤销本页阅读权').click()
  await review(page, { privateText: answer })
  await button(panel, '申请限时阅读').waitFor()
  await cleared(page)
  inspect(host)
}

async function migrate({ page, host }, fixture) {
  const panel = management(page)
  const data = join(host.state, 'data/session-migration')
  const backups = join(data, 'backups')
  const restored = join(data, 'restored')
  await button(panel, '备份与续跑').click()
  await panel.getByText('检查原生会话加载状态', { exact: true }).click()
  await panel.getByLabel('原生会话 ID', { exact: true }).fill(fixture.parent)
  await button(panel, '核实加载状态').click()
  await panel.getByText(/原生客户端控制接口离线/).waitFor()
  assert.deepEqual(observations(host), [])
  const wal = join(host.home, '.codex/state_5.sqlite-wal')
  writeFileSync(wal, 'fixture-live')
  await button(panel, '读取停机索引').click()
  await panel.getByText(/索引不可用/).waitFor()
  await button(panel, '收起索引').click()
  unlinkSync(wal)
  await button(panel, '读取停机索引').click()
  await panel.getByRole('checkbox', { name: '备份 ' + fixture.parent }).check()
  await button(panel, '备份所选会话').click()
  await modal(page).waitFor()
  const original = readFileSync(fixture.path)
  appendFileSync(fixture.path, '{"type":"event_msg","payload":{"type":"fixture-change"}}\n')
  await review(page, { expected: [fixture.parent, fixture.child], privateText: '/fixture/source' })
  await panel.getByText(/操作未完成/).waitFor()
  assert(!existsSync(backups))
  writeFileSync(fixture.path, original)
  await button(panel, '备份所选会话').click()
  await review(page, { expected: [fixture.parent, fixture.child], privateText: 'private-tool-result' })
  await panel.getByText(/备份已核实 · 2/).waitFor()
  const [archive] = readdirSync(backups)
  assert.equal(index(join(backups, archive)).threads.length, 2)
  await button(panel, '核准目标映射').click()
  await review(page, { expected: ['默认', 'openai'], privateText: '/fixture/source' })
  await button(panel, '恢复隔离副本').waitFor()
  assert(!existsSync(restored), 'Mapping must never materialize files')
  await button(panel, '恢复隔离副本').click()
  await review(page, { cancel: true })
  assert(!existsSync(restored), 'Preview cancellation must not publish files')
  await button(panel, '恢复隔离副本').click()
  await review(page, { expected: ['默认', 'openai'], privateText: '/fixture/source' })
  await panel.getByText('已恢复 · 未自动启动').waitFor()
  const [copy] = readdirSync(restored)
  const location = join(restored, copy)
  const graph = index(location)
  assert.equal(graph.backup_id, archive)
  const branch = graph.threads.find(row => row.id === fixture.child)
  assert.equal(branch.parent_id, fixture.parent)
  assert.equal(branch.model_provider, 'openai')
  assert(branch.cwd.startsWith(join(host.state, 'workspaces/')))
  assert.deepEqual(readFileSync(fixture.path), original)
  assert(!observations(host).some(row => row.event === 'thread/fork'))
  await cleared(page)
  return join(location, 'codex', branch.rollout_path)
}

async function resume({ page, host }, fixture, copy) {
  const panel = management(page)
  await panel.getByRole('combobox', { name: '待续跑分支' }).selectOption(fixture.child)
  await panel.getByRole('combobox', { name: '受管交互实例' }).selectOption({ label: name })
  const start = button(panel, '启动所选分支')
  await start.click()
  await modal(page).waitFor()
  const original = readFileSync(copy)
  appendFileSync(copy, 'corrupt-synthetic-copy')
  await review(page, { expected: [fixture.child, name], privateText: host.home })
  await panel.getByText(/操作未完成/).waitFor()
  assert(!observations(host).some(row => row.event === 'thread/fork'))
  writeFileSync(copy, original)
  const marker = join(host.home, 'replace-on-start')
  writeFileSync(marker, fixture.child, { mode: 0o600 })
  await start.click()
  await review(page, { expected: [fixture.child, name], privateText: host.home })
  await panel.getByText(/操作未完成/).waitFor()
  assert(!existsSync(marker))
  assert(!observations(host).some(row => row.event === 'thread/fork'))
  await start.click()
  await review(page, { expected: [fixture.child, 'sessions.resume'], privateText: host.home })
  await panel.getByText(/临时分支已启动/).waitFor()
  const observed = observations(host)
  const forks = observed.filter(row => row.event === 'thread/fork')
  assert.equal(forks.length, 1)
  assert.equal(forks[0].path, copy)
  assert(!observed.some(row => ['thread/start', 'turn/start'].includes(row.event)))
  assert.deepEqual(readFileSync(copy), original)
  await openInstances(page)
  await stopInstance(page, name)
  await closeManagement(page)
  await cleared(page)
  const events = inspect(host)
  for (const action of ['open', 'archive', 'import', 'hide', 'close', 'backup', 'map', 'restore', 'resume']) {
    assert(events.some(event => event.capability === 'sessions.' + action))
  }
}

const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
const machines = []
try {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  context.on('weberror', error => errors.push(error.error().name))
  const remote = process.argv.includes('--remote')
  const target = await prepareConsole(context, { role: remote ? 'node' : 'standalone', name: 'Sessions' })
  machines.push(target)
  const { host } = target
  let { page } = target
  if (remote) {
    const hub = await prepareConsole(context, { role: 'hub', name: 'Hub' })
    machines.push(hub)
    await pairConsoles(hub, target, [
      'login.read:codex', 'login.manage:codex', 'instances.read', 'instances.manage',
      'sessions.read:codex', 'sessions.edit:codex', 'sessions.export:codex', 'sessions.backup:codex',
      'sessions.map:codex', 'sessions.restore:codex',
    ])
    page = hub.page
    await switchTarget(page, target.name)
  }
  const machine = { host, page }
  installLogins(host, { codexFallback: client })
  const fixture = source(host, true)
  step('Register a managed account and stopped interactive instance in the browser')
  await bindLogin(page, host, 'Native session')
  await createInstance(page, name)
  if (remote) {
    step('Delegate only the selected instance for reading, starting and resuming the branch')
    await limitToInstance(page, target)
  }
  step('Read, export, classify, import, hide and revoke an independent reading grant')
  await reader(machine)
  step('Reject a live database and a changed branch, then approve backup, mapping and isolated restore')
  const copy = await migrate(machine, fixture)
  step('Refuse a changed restore and fork only the approved child without submitting any turn')
  await resume(machine, fixture, copy)
  if (remote) {
    const hub = machines[1].host
    inspect(hub)
    assert(!existsSync(join(hub.state, 'data/session-migration/backups')))
    assert(!existsSync(join(hub.state, 'data/session-migration/restored')))
    assert.deepEqual(observations(hub), [])
  }
  assert.deepEqual(errors, [])
  step('PASS')
} finally {
  try { await Promise.all(machines.map(machine => machine.close())) } finally { await browser.close() }
}
