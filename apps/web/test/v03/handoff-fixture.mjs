// Install ordinary test artifacts through the reviewed Web upload flow. No
// plugin is discovered by the test runner and no management API is called.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'
import { inspect, mutate, open, publish, registry, staged } from './plugins-fixture.mjs'

const root = resolve(import.meta.dirname, '../../../..')
const bin = process.env.AGENTDROME_TEST_BIN ? dirname(process.env.AGENTDROME_TEST_BIN) : join(root, 'target/debug')

export async function install(page, id, grants = []) {
  const file = id === 'alternate-telemetry' ? join(root, 'examples/alternate-telemetry/plugin.py') :
    join(bin, 'agentdrome-' + id)
  const buffer = readFileSync(file)
  const sha256 = createHash('sha256').update(buffer).digest('hex')
  const item = { manifest: { id, requires: grants }, sha256 }
  await open(page)
  const panel = management(page)
  await panel.getByLabel('选择 v1 程序').setInputFiles(file)
  await button(panel, '暂存文件').click()
  await review(page, { expected: [sha256, String(buffer.length)] })
  await staged(page, item).getByText('摘要已核对 · 尚未执行').waitFor({ timeout: 120_000 })
  await inspect(page, item)
  await publish(page, item)
  for (const grant of grants) await mutate(page, item, '核准 ' + grant)
  return item
}

export async function openHandoff(page) {
  await page.bringToFront()
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '状态交接').click()
  await panel.getByRole('region', { name: '状态交接向导' }).waitFor()
  return panel
}

export async function snapshot(page, family, to, { overwrite, blocked = false } = {}) {
  const panel = await openHandoff(page)
  await button(panel, '状态切换').click()
  await panel.getByLabel('交接内容').selectOption(family)
  await panel.getByLabel('目标插件').selectOption(to)
  await button(panel, '核对快照').click()
  const table = panel.getByRole('table', { name: '快照差异' })
  await table.waitFor()
  assert((await table.innerText()).includes(to))
  const submit = button(panel, '预演切换')
  const replace = panel.getByRole('checkbox', { name: /我已备份/ })
  const reenter = panel.getByRole('checkbox', { name: /我理解目标密钥/ })
  if (overwrite !== undefined) assert.equal(await replace.isVisible(), overwrite)
  for (const check of [replace, reenter]) {
    if (await check.isVisible()) {
      assert(await submit.isDisabled(), 'Overwrite and reauthorization must be explicit')
      await check.check()
    }
  }
  if (family === 'accounts') assert(await reenter.isChecked())
  assert.equal(await submit.isDisabled(), blocked)
  return submit
}

export async function switchStore(page, family, from, to, options = {}) {
  const submit = await snapshot(page, family, to, options)
  const table = management(page).getByRole('table', { name: '快照差异' })
  const counts = await table.getByRole('row').filter({ hasText: '记录总数' }).getByRole('cell').allTextContents()
  const [count, displaced] = counts.map(s => Number(s.replaceAll(',', '')))
  assert(counts.length === 2 && [count, displaced].every(n => Number.isSafeInteger(n) && n >= 0))
  if (options.count !== undefined) assert.equal(count, options.count, family + ' source rows')
  if (options.displaced !== undefined) assert.equal(displaced, options.displaced, family + ' previous destination rows')
  const plan = await management(page).locator('details').filter({ hasText: '查看计划摘要及整组能力' }).locator('code').textContent()
  assert.match(plan, /^[0-9a-f]{64}$/)
  await submit.click()
  await review(page, { expected: [from, to, '交接计划 SHA-256', plan], privateText: options.privateText, cancel: options.cancel })
  if (options.cancel) return
  const result = management(page).getByRole('article', { name: '交接回读结果' })
  await result.getByText('当前绑定 ' + to, { exact: false }).waitFor()
  const receipt = await result.innerText()
  assert(receipt.includes(from + ' → ' + to + ' · 逐页内容和摘要一致'))
  assert(receipt.includes('已回读 ' + count + ' 条记录'))
  assert(receipt.includes(plan))
  return count
}

export async function pending(page, title) {
  const panel = await openHandoff(page)
  await button(panel, '账号补录').click()
  await button(panel, '核对待授权账号').click()
  const form = panel.getByRole('form', { name: '重新授权 ' + title + ' 凭据' })
  await form.waitFor()
  return form
}

export async function reenter(page, title, value, { cancel, endpoint } = {}) {
  const form = await pending(page, title)
  const key = form.getByLabel('新的 API 密钥')
  assert.equal(await key.getAttribute('type'), 'password')
  await key.fill(value)
  await button(form, '预演重新授权').click()
  assert.equal(await key.inputValue(), '')
  await review(page, { expected: [title, ...(endpoint ? [endpoint] : [])], privateText: value, cancel })
  if (!cancel) await management(page).getByText(/已重新授权，已回读修订/).waitFor()
}

export function accounts(host, owner) {
  const db = new DatabaseSync(join(host.state, 'data', owner, 'accounts.sqlite3'), { readOnly: true })
  try {
    return db.prepare('SELECT public, secret IS NOT NULL AS has_value FROM accounts ORDER BY rowid').all()
      .map(({ public: record, has_value }) => ({ ...JSON.parse(record), has_value }))
  } finally {
    db.close()
  }
}

export function checkHistory(host, secrets) {
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true })
  try {
    const status = JSON.stringify([
      db.prepare('SELECT entry FROM audit').all(),
      db.prepare('SELECT v FROM kv WHERE k=?').get('management.operations.v1'),
    ])
    for (const secret of secrets) assert(!status.includes(secret), 'Private data reached the management audit')
  } finally {
    db.close()
  }
}

export async function transferDefinition(page, host, label, count) {
  const panel = await openHandoff(page)
  await button(panel, 'v1 启动定义').click()
  await button(panel, '核对启动定义').click()
  const create = panel.getByRole('form', { name: '添加 v1 启动定义' })
  await create.getByLabel('定义名称').fill('移交样本')
  await create.getByLabel('受管工作目录').selectOption('default')
  await button(create, '预演添加定义').click()
  await review(page, { expected: ['移交样本', ...(label ? [label] : [])], privateText: host.home })
  await button(panel, '核对启动定义').click()
  const definition = panel.getByRole('article', { name: '启动定义 移交样本' })
  const previous = await definition.innerText()
  await install(page, 'codex-managed')
  const records = await switchStore(page, 'managed/codex', 'codex', 'codex-managed', { count, privateText: host.home })
  assert(records >= 1)
  assert(!registry(host).disabled.includes('codex'))
  await switchStore(page, 'managed/codex', 'codex-managed', 'codex', { count: records, displaced: records, overwrite: true })
  await button(panel, 'v1 启动定义').click()
  await button(panel, '核对启动定义').click()
  assert.equal(await definition.innerText(), previous)
  await button(definition, '移除定义').click()
  await review(page, { expected: ['移交样本'], privateText: host.home })
  await button(panel, '核对启动定义').click()
  await panel.getByText('尚无 v1 启动定义。').waitFor()
  return records
}
