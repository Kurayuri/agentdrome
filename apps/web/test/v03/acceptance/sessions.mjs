// Keep reading grants, backup, mapping, restoration and fork approvals separate
// even when the operator has already bound this client and its workspace.
import assert from 'node:assert/strict'
import { appendFileSync, existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { observations, openInstances, stopInstance } from '../instances-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { answer, cleared, index, inspect, message, openSessions, permit, read, source } from '../sessions-fixture.mjs'

export const grants = ['sessions.read', 'sessions.edit', 'sessions.export', 'sessions.backup',
  'sessions.map', 'sessions.restore', 'sessions.resume']
export const otherGrants = ['sessions.read']

async function limited(ctx) {
  const { page, other, evidence } = ctx
  source(other.host)
  await ctx.go(other)
  await openSessions(page)
  const panel = management(page)
  await permit(page, 30)
  const article = await read(page)
  assert(await button(article, '归档').isDisabled())
  assert(await button(article, '导出 JSON').isDisabled())
  assert(await button(panel, '导入文本包').isDisabled())
  await panel.getByText(/阅读权已过期/).waitFor({ timeout: 36_000 })
  await cleared(page)
  evidence('D01', '限时阅读到期后清空内容', '乙的 30 秒授权自然到期，正文、搜索条件和浏览器存储均不再含合成文本', other)
  await permit(page)
  await read(page)
  await button(panel, '备份与续跑').click()
  await panel.getByText(/未委托原生会话备份/).waitFor()
  assert.equal(await button(panel, '读取停机索引').count(), 0)
  await cleared(page)
  inspect(other.host)
  evidence('D02', '乙只委托阅读，不能导出、编辑或迁移', '归档、导出与导入均不可用，离开阅读页清空内容，备份页不提供读取索引入口', other)
  await ctx.go()
}

async function reader({ page, host, hub, evidence }) {
  await openSessions(page)
  const panel = management(page)
  await permit(page)
  const article = await read(page)
  const download = page.waitForEvent('download')
  await button(article, '导出 JSON').click()
  const copy = await download
  const file = await copy.path()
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
  await read(page, 'imported')
  await copy.delete()
  await button(panel, '撤销本页阅读权').click()
  await review(page, { privateText: answer })
  await button(panel, '申请限时阅读').waitFor()
  await cleared(page)
  const events = inspect(host)
  inspect(hub.host)
  for (const action of ['open', 'archive', 'import', 'close']) {
    assert(events.some(event => event.capability === 'sessions.' + action))
  }
  evidence('D01', '目标限时授权阅读，撤权后清空', '撤销后回到申请界面，正文不再出现在页面、地址或浏览器存储')
  evidence('D02', '检索、导出、分类、导入与阅读各自受控', '下载内容可回读，归档与导入范围匹配，中心与甲的审计均不含正文')
}

async function branch({ page, host, hub, development, evidence }, native) {
  const baseline = observations(host).length
  const upstream = development.server.calls.length
  const panel = management(page)
  const data = join(host.state, 'data/session-migration')
  const backups = join(data, 'backups')
  const restored = join(data, 'restored')
  const original = readFileSync(native.path)
  await button(panel, '备份与续跑').click()
  await button(panel, '读取停机索引').click()
  await panel.getByRole('checkbox', { name: '备份 ' + native.parent }).check()
  await button(panel, '备份所选会话').click()
  await page.getByRole('dialog', { name: '核对管理操作' }).waitFor()
  // Simulate the synthetic native client appending to its own source file.
  appendFileSync(native.path, '{"type":"event_msg","payload":{"type":"fixture-change"}}\n')
  await review(page, { expected: [native.parent, native.child], privateText: '/fixture/source' })
  await panel.getByText(/操作未完成/).waitFor()
  assert(!existsSync(backups))
  writeFileSync(native.path, original)
  await button(panel, '备份所选会话').click()
  await review(page, { expected: [native.parent, native.child], privateText: 'private-tool-result' })
  await panel.getByText(/备份已核实 · 2/).waitFor()
  const [archive] = readdirSync(backups)
  assert.equal(index(join(backups, archive)).threads.length, 2)
  await button(panel, '核准目标映射').click()
  await review(page, { expected: ['默认', 'openai'], privateText: '/fixture/source' })
  await button(panel, '恢复隔离副本').waitFor()
  assert(!existsSync(restored))
  await button(panel, '恢复隔离副本').click()
  await review(page, { cancel: true })
  assert(!existsSync(restored))
  evidence('D03', '预演后源文件发生变化须阻止备份，恢复预演可以取消', '源文件冲突时实际备份目录不存在，重新核准后备份两条，取消恢复未产生副本')
  await button(panel, '恢复隔离副本').click()
  await review(page, { expected: ['默认', 'openai'], privateText: '/fixture/source' })
  await panel.getByText('已恢复 · 未自动启动').waitFor()
  const location = join(restored, readdirSync(restored)[0])
  const graph = index(location)
  assert.equal(graph.backup_id, archive)
  const child = graph.threads.find(row => row.id === native.child)
  assert.equal(child.parent_id, native.parent)
  assert.equal(child.model_provider, 'openai')
  assert.equal(observations(host).length, baseline)
  await panel.getByRole('combobox', { name: '待续跑分支' }).selectOption(native.child)
  await panel.getByRole('combobox', { name: '受管交互实例' }).selectOption({ label: development.label })
  await button(panel, '启动所选分支').click()
  await review(page, { expected: [native.child, development.label, 'sessions.resume'], privateText: host.home })
  await panel.getByText(/临时分支已启动/).waitFor()
  const events = observations(host).slice(baseline)
  assert.deepEqual(events.filter(row => row.event === 'thread/fork').map(row => row.path),
    [join(location, 'codex', child.rollout_path)])
  assert(!events.some(row => ['thread/start', 'turn/start'].includes(row.event)))
  await openInstances(page)
  await stopInstance(page, development.label)
  await closeManagement(page)
  await cleared(page)
  assert.deepEqual(readFileSync(native.path), original)
  assert(!existsSync(join(hub.host.state, 'data/session-migration/backups')))
  assert.equal(development.server.calls.length, upstream)
  inspect(host)
  evidence('D03', '备份、映射、隔离恢复、选分支续跑依次确认', '保留原始父子关系与源文件，指定实例仅派生一次选中分支，未发消息或请求上游')
}

export async function run(ctx) {
  const native = source(ctx.host, true)
  await limited(ctx)
  await reader(ctx)
  await branch(ctx, native)
}
