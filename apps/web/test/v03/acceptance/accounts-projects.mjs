import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { openCatalog } from './accounts-fixture.mjs'

const service = 'research-docs'
const prompt = 'review-guide'
const text = 'Review checklist\n\n  Keep user edits.\n'
const current = path => readFileSync(path, 'utf8')
const article = (scope, name) => scope.getByRole('article', { name, exact: true })

function externalFixture(host) {
  assert(basename(host.home).startsWith('agentdrome-browser-'))
  const file = join(host.home, '.codex', 'config.toml')
  const guide = join(host.home, '.codex', 'AGENTS.md')
  const previous = '# Existing user configuration\n' + (existsSync(file) ? current(file) : '[history]\npersistence = "none"\n')
  const existing = 'Existing user instruction.\n' + (existsSync(guide) ? current(guide) : '')
  writeFileSync(file, previous, { mode: 0o600 })
  writeFileSync(guide, existing, { mode: 0o600 })
  return { file, guide, previous, existing }
}

async function definitions({ page, host, target, panel, file, guide, previous, existing }) {
  const row = article(panel, service)
  await button(panel, '登记服务').click()
  await panel.getByLabel('服务 ID').fill(service)
  await panel.getByLabel('MCP 服务地址').fill('https://docs.example.invalid/mcp')
  assert.equal(await panel.getByLabel('MCP_ 令牌变量名').count(), 0)
  await button(panel, '预演登记').click()
  await review(page, { expected: [target.name, service, 'projects.shared'], privateText: host.home })
  await button(row, '检查可用性').click()
  await row.getByText(/地址格式通过/).waitFor()
  assert.equal(current(file), previous)
  await button(row, '同步并启用').click()
  await review(page, { cancel: true, expected: [target.name, service, 'projects.apply'] })
  assert.equal(current(file), previous)
  await button(row, '同步并启用').click()
  await review(page, { expected: [target.name, service, 'projects.apply'] })
  await button(row, '回退配置').waitFor()
  assert(current(file).includes(previous) && current(file).includes('docs.example.invalid'))
  await button(row, '回退配置').click()
  await review(page, { expected: [service] })
  await button(row, '同步并启用').waitFor()
  assert.equal(current(file), previous)

  await button(panel, '技能与提示词').click()
  await button(panel, '新建模板').click()
  await panel.getByLabel('模板 ID').fill(prompt)
  await panel.getByLabel('Markdown 正文').fill(text)
  await button(panel, '预演模板变更').click()
  await review(page, { expected: [prompt, 'Keep user edits.', 'projects.shared'], privateText: 'Existing user instruction.' })
  const item = article(panel, prompt)
  await button(item, '检查来源').click()
  await item.getByText(/来自编辑器/).waitFor()
  await button(item, '编辑模板').click()
  const editor = panel.getByLabel('Markdown 正文')
  await editor.waitFor()
  assert.equal(await editor.inputValue(), text)
  await button(panel, '放弃编辑').click()
  assert.equal(current(guide), existing)
}

async function skills({ page, panel, host, other, target, guide, existing, evidence }) {
  const id = 'review-diff'
  const row = article(panel, id)
  const path = join(host.home, '.codex/skills', id, 'SKILL.md')
  const first = '---\nname: ' + id + '\ndescription: Review a change\n---\nPreserve the original instructions.\n'
  const next = first + 'Check the staged files.\n'
  async function change(label, cancel = false) {
    await button(row, label).click()
    await review(page, { cancel, expected: [id, target.name, 'projects.apply'], privateText: host.home })
  }
  assert(!existsSync(path))
  await button(panel, '新建模板').click()
  await panel.getByLabel('模板 ID').fill(id)
  await panel.getByRole('combobox', { name: '种类' }).selectOption('skill')
  await panel.getByLabel('Markdown 正文').fill(first)
  await button(panel, '预演模板变更').click()
  await review(page, { expected: [id, 'projects.shared', '1.0.0'], privateText: host.home })
  await row.getByText(id + ' · 技能 · 1.0.0', { exact: true }).waitFor()
  assert(!existsSync(path))
  await change('启用模板', true)
  assert(!existsSync(path))
  await change('启用模板')
  await button(row, '停用模板').waitFor()
  assert.equal(current(path), first)
  await button(row, '编辑模板').click()
  const editor = panel.getByLabel('Markdown 正文')
  assert.equal(await editor.inputValue(), first)
  await panel.getByLabel('版本号').fill('1.1.0')
  await editor.fill(next)
  await button(panel, '预演模板变更').click()
  await review(page, { expected: [id, 'projects.shared', '1.1.0'], privateText: host.home })
  await button(row, '更新发布').waitFor()
  assert.equal(current(path), first)
  await change('更新发布')
  await button(row, '更新发布').waitFor({ state: 'hidden' })
  assert.equal(current(path), next)
  assert(!existsSync(join(host.home, '.gemini/config/skills', id, 'SKILL.md')))
  assert(!existsSync(join(other.host.home, '.codex/skills', id, 'SKILL.md')))
  await change('回退发布')
  await button(row, '更新发布').waitFor()
  assert.equal(current(path), first)
  await change('停用模板')
  await button(row, '启用模板').waitFor()
  assert(!existsSync(path))
  assert.equal(current(guide), existing)
  await button(row, '移除模板').click()
  await review(page, { expected: [id, 'projects.shared'] })
  await row.waitFor({ state: 'hidden' })
  evidence('B13', '技能登记、启用、版本更新和回退分别核准', '仅甲的 Codex 收到技能文件，取消发布不落盘，新版单独发布后可逐字回退到旧版，停用和移除不改提示词')
}

async function compositions({ page, panel, host, guide, existing, previous, file, development }) {
  await button(panel, '工作区组合').click()
  const workspace = panel.getByLabel('工作区范围')
  const save = async id => {
    await button(panel, '新建组合').click()
    await panel.getByRole('checkbox', { name: new RegExp(id) }).check()
    if (!development) await panel.getByRole('checkbox', { name: new RegExp(service) }).check()
    await button(panel, '核对并保存引用').click()
    await review(page, { expected: [id, 'projects.edit'], privateText: host.home })
    await button(panel, '核对组合').waitFor()
  }
  await save(prompt)
  if (development) {
    await workspace.selectOption('default')
    await save(service)
  }
  assert.equal(current(guide), existing)
  assert.equal(current(file), previous)
  await button(panel, '核对组合').click()
  const report = panel.getByRole('region', { name: '核对组合' })
  const item = article(report, prompt)
  await item.getByText(/全局 · 等待应用/).waitFor()
  if (development) await article(report, service).getByText(/工作区 · 等待应用/).waitFor()
  await button(item, '核对单项差异').click()
  await item.getByText(/Keep user edits\./).waitFor()
  assert(!(await item.innerText()).includes('Existing user instruction.'))
  await button(item, '预演应用这一项').click()
  await review(page, { expected: ['projects.apply', prompt], privateText: host.home })
  const log = panel.getByRole('region', { name: '组合发布记录' })
  await button(log, '回退此项').waitFor()
  assert(current(guide).includes(existing) && current(guide).includes(text))
  assert.equal(current(file), previous)
  await button(log, '回退此项').click()
  await review(page, { expected: [prompt, 'projects.apply'], privateText: host.home })
  await log.getByText(/已回退/).waitFor()
  assert.equal(current(guide), existing)
  await report.getByRole('checkbox', { name: '导出 ' + service }).check()
  const [download] = await Promise.all([
    page.waitForEvent('download'), button(report, '导出引用（1）').click(),
  ])
  const packed = current(await download.path())
  assert(!packed.includes(host.home) && !packed.includes(text) && !packed.includes('example.invalid'))
  const bundle = JSON.parse(packed)
  assert.equal(bundle.items.length, 1)
  assert.deepEqual(Object.keys(bundle.items[0]).sort(), ['digest','enabled','id','kind'])
  assert.equal(bundle.items[0].id, service)
  await button(panel, '关闭核对').click()
  if (development) await workspace.selectOption('')
  else {
    await button(panel, '删除组合').click()
    await review(page, { expected: ['projects.edit'], privateText: host.home })
    await button(panel, '新建组合').waitFor()
  }
  await button(panel, '导入引用包').click()
  await panel.getByLabel('项目引用包').setInputFiles({ name: 'refs.json', mimeType: 'application/json', buffer: Buffer.from(packed) })
  await button(panel, '检查公开引用').click()
  const choice = panel.getByLabel(/research-docs 对应本机/)
  await choice.waitFor()
  assert.equal(await choice.inputValue(), '')
  assert(await button(panel, '预演合并引用').isDisabled())
  await choice.selectOption(service)
  await button(panel, '预演合并引用').click()
  await review(page, { expected: [service, 'projects.edit'], privateText: host.home })
  await panel.getByRole('region', { name: '项目组合' }).getByText(/research-docs/).waitFor()
  assert.equal(current(file), previous)
}

async function conflict({ page, panel, file }) {
  await button(panel, 'MCP 服务').click()
  const row = article(panel, service)
  await button(row, '同步并启用').click()
  await review(page, { expected: [service] })
  await button(row, '回退配置').waitFor()
  const modified = current(file).replace('docs.example.invalid', 'changed.example.invalid')
  assert(modified.includes('changed.example.invalid'))
  writeFileSync(file, modified)
  await button(management(page), '重新核对').click()
  await row.getByText(/已被手动修改/).waitFor()
  assert(await button(row, '回退配置').isDisabled())
  await button(row, '解除托管').click()
  await review(page, { expected: [service] })
  await row.getByText(/与未托管条目同名/).waitFor()
  assert.equal(current(file), modified)
}

export async function projects(ctx) {
  const panel = await openCatalog(ctx.page, '项目配置')
  const data = { ...ctx, panel, ...externalFixture(ctx.host) }
  await definitions(data)
  await skills(data)
  await compositions(data)
  await conflict(data)
  await closeManagement(ctx.page)
  ctx.evidence('B13', '目录、原生发布和引用包分开核准', 'MCP 和提示词写入后按回执还原原文，用户改动阻断回退，引用包无路径和正文，接收时必须显式匹配')
}
