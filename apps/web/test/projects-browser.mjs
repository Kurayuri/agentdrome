import assert from 'node:assert/strict'
import { dirname, join } from 'node:path'
import { readFileSync, writeFileSync } from 'node:fs'

// Every path comes from the disposable hub. No MCP client or service is
// contacted. The checks include the native files, not just a success toast.
export async function verifyProjects({
  page,
  hub,
  nav,
  modal,
  button,
  field,
  preview,
  confirm,
  capture,
  verifyMobileTables,
}) {
  const root = dirname(hub.sessions)
  const file = join(root, 'config.toml')
  const prompt = join(root, 'AGENTS.md')
  const previous = '# Keep this comment\n[history]\npersistence = "none"\n'
  const existing = 'An existing user instruction.\n'
  writeFileSync(file, previous, { mode: 0o600 })
  writeFileSync(prompt, existing, { mode: 0o600 })
  const text = (path) => readFileSync(path, 'utf8')
  const row = (name) => page.getByRole('row').filter({ hasText: name })
  const submit = async () => {
    await preview()
    await confirm()
  }
  await nav('项目配置')
  await button('登记服务').click()
  await field('id').fill('research-docs')
  await field('url').fill('https://docs.example.invalid/mcp')
  await field('bearer_token_env_var').fill('MCP_DOCS_TOKEN')
  await submit()
  await button('同步并启用', row('research-docs')).waitFor()
  assert.equal(text(file), previous)
  await page.getByRole('combobox', { name: '目标应用' }).selectOption('agy')
  await row('research-docs').getByText('此应用不支持').waitFor()
  await page.getByRole('combobox', { name: '目标应用' }).selectOption('codex')
  await button('同步并启用', row('research-docs')).click()
  await preview()
  assert.equal(text(file), previous)
  await confirm()
  assert.ok(text(file).includes(previous) && text(file).includes('MCP_DOCS_TOKEN'))
  await button('回退', row('research-docs')).click()
  await submit()
  assert.equal(text(file), previous)
  await capture('projects-mcp')

  await button('技能与提示词').click()
  await button('新建模板').click()
  await field('kind').selectOption('prompt')
  await field('id').fill('review-guide')
  const content = 'Review checklist\n\n  Keep user edits.\n'
  await field('content').fill(content)
  await preview()
  assert.ok((await modal.textContent()).includes('Keep user edits.'))
  await confirm()
  await button('编辑', row('review-guide')).click()
  assert.equal(await field('content').inputValue(), content)
  await button('取消', modal).click()
  assert.equal(text(prompt), existing)

  await button('工作区组合').click()
  await button('设置全局组合').click()
  await page.getByRole('checkbox', { name: /提示词 · review-guide/ }).check()
  await button('预览组合').click()
  await submit()
  await button('新建工作区').click()
  await page.getByLabel('项目绝对路径').fill(dirname(root))
  await page.getByRole('checkbox', { name: /MCP 服务 · research-docs/ }).check()
  await button('预览组合').click()
  await submit()
  await button('逐项核对', row(dirname(root))).click()
  await row('review-guide')
    .getByText(/全局 · 修订/)
    .waitFor()
  await row('research-docs')
    .getByText(/项目 · 修订/)
    .waitFor()
  await button('查看变更', row('review-guide')).click()
  await page.getByText(/Keep user edits\./).waitFor()
  await capture('projects-review')
  await button('预览应用这一项').click()
  await preview()
  assert.equal(text(prompt), existing)
  await confirm()
  assert.ok(text(prompt).includes(content) && text(prompt).startsWith(existing))
  assert.equal(text(file), previous)
  await button('回退此项', row('review-guide')).waitFor()
  const desktop = page.viewportSize()
  await page.setViewportSize({ width: 360, height: 800 })
  await verifyMobileTables()
  await capture('mobile-projects')
  await page.setViewportSize(desktop)
  await button('回退此项', row('review-guide')).click()
  await submit()
  assert.equal(text(prompt), existing)
  await page.getByLabel('导出 research-docs').check()
  const pending = page.waitForEvent('download')
  await button('导出引用（1）').click()
  const download = await pending
  const packed = text(await download.path())
  const bundle = JSON.parse(packed)
  assert.deepEqual(Object.keys(bundle).sort(), ['app', 'format', 'items'])
  assert.deepEqual(Object.keys(bundle.items[0]).sort(), ['digest', 'enabled', 'id', 'kind'])
  assert.equal(bundle.items.length, 1)
  assert.equal(bundle.items[0].id, 'research-docs')
  assert.ok(!packed.includes('MCP_DOCS_TOKEN') && !packed.includes(dirname(root)))
  await button('关闭核对').click()
  await button('导入引用').click()
  await page.getByLabel('项目绝对路径').fill(root)
  await page
    .getByLabel('引用包文件')
    .setInputFiles({ name: 'refs.json', mimeType: 'application/json', buffer: Buffer.from(packed) })
  const match = page.getByRole('combobox', { name: '本机对应项 research-docs' })
  await match.waitFor()
  assert.equal(await match.inputValue(), '')
  assert.ok(await button('预览合并').isDisabled())
  await match.selectOption({ index: 1 })
  await button('预览合并').click()
  await submit()
  await row(root).getByText('1 项').waitFor()
  assert.equal(text(file), previous)
  await button('MCP 服务').click()
  await button('同步并启用', row('research-docs')).click()
  await submit()
  const modified = text(file).replace('docs.example.invalid', 'changed.example.invalid')
  writeFileSync(file, modified)
  await button('刷新').click()
  await button('解除托管', row('research-docs')).click()
  await submit()
  assert.equal(text(file), modified)
  await row('research-docs').getByText('存在未受管同名项').waitFor()
}
