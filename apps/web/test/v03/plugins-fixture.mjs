// Synthetic ProcessV1 inputs and independent readback only. The service itself
// must create each registration, permission, suite and binding via the Web UI.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'

const digest = bytes => createHash('sha256').update(bytes).digest('hex')

export function fixture(version = '1', id = 'web-reader', fields = {}, invoke = 'result = {"ok": True}') {
  const manifest = { id, name: 'Temporary reader', version, protocol: 1,
    capabilities: [{ id: 'fixture.read', title: 'Test reader', effect: 'read' }],
    apps: ['codex', 'agy'], requires: ['provider.references', 'account.get'], ...fields }
  const script = [
    '#!/usr/bin/python3',
    'import json, os, pathlib',
    'request = json.loads(input())',
    'home = pathlib.Path(os.environ["AGENTDROME_HOME"])',
    'manifest = json.loads(' + JSON.stringify(JSON.stringify(manifest)) + ')',
    'if request["method"] == "manifest":',
    '    with (home/"discoveries").open("a") as out: print(manifest["id"], manifest["version"], file=out)',
    '    folder = home/"data"/manifest["id"]',
    '    folder.mkdir(mode=0o700, exist_ok=True)',
    '    (folder/"retained").touch()',
    '    result = manifest',
    'else:',
    ...invoke.trim().split('\n').map(line => '    ' + line),
    'print(json.dumps({"jsonrpc":"2.0","id":1,"result":result}))',
    // Exercise several bounded upload chunks and a short final chunk.
    '#' + 'synthetic-plugin-bytes'.repeat(26000),
    '',
  ].join('\n')
  const buffer = Buffer.from(script)
  return { manifest, sha256: digest(buffer), file: { name: id + '-' + version, mimeType: 'application/octet-stream', buffer } }
}

export function catalog(host, item) {
  const folder = join(host.state, 'catalog')
  mkdirSync(folder, { mode: 0o700 })
  const file = 'program'
  const entry = { manifest: item.manifest, sha256: item.sha256, file }
  writeFileSync(join(folder, file), item.file.buffer, { mode: 0o600 })
  writeFileSync(join(folder, 'index.json'), JSON.stringify({ schema: 1, source: 'test-catalog', plugins: [entry] }),
    { mode: 0o600 })
}

export function discoveries(host) {
  const file = join(host.state, 'discoveries')
  return existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n') : []
}

export function registry(host) {
  // The host can still hold the WAL lock while post-confirmation reads run.
  // Wait on this read-only connection, never resubmit a management command.
  const db = new DatabaseSync(join(host.state, 'host.sqlite3'), { readOnly: true, timeout: 3000 })
  try {
    const kv = db.prepare('SELECT v FROM kv WHERE k = ?')
    const events = db.prepare('SELECT entry FROM audit').all()
    const history = JSON.stringify([events, kv.get('management.operations.v1')])
    for (const text of [host.home, 'synthetic-plugin-bytes', 'Temporary reader', '"ticket"', 'web-reader']) {
      assert(!history.includes(text), 'Private plugin data reached a durable management record')
    }
    return JSON.parse(kv.get('registry').v)
  } finally {
    db.close()
  }
}

export async function open(page, tab = '安装与更新') {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '插件与套件').click()
  await switchPane(page, tab)
}

export async function switchPane(page, tab) {
  await button(management(page), tab).click()
}

export const card = (page, item) => management(page).getByRole('article', { name: '插件 ' + item.manifest.id, exact: true })
export const staged = (page, item) => management(page).getByRole('article', { name: '暂存 ' + item.sha256, exact: true })

export async function upload(page, item) {
  const panel = management(page)
  const field = panel.getByLabel('选择 v1 程序')
  await field.waitFor()
  assert(await field.isEnabled(), 'Another file is still being uploaded')
  await field.setInputFiles(item.file)
  await panel.getByLabel('上传单文件程序', { exact: true }).getByText('SHA-256 ' + item.sha256, { exact: true }).waitFor()
  await button(panel, '暂存文件').click()
  await review(page, { expected: [item.sha256, String(item.file.buffer.length)] })
  await staged(page, item).getByText('摘要已核对 · 尚未执行').waitFor()
}

export async function inspect(page, item, cancel = false) {
  await button(staged(page, item), '核对并信任程序').click()
  await review(page, { cancel, expected: [item.sha256, '文件与网络权限'] })
}

export async function publish(page, item, upgrade = false) {
  const area = management(page).getByRole('article', { name: '暂存 ' + item.manifest.id, exact: true })
  await button(area, upgrade ? '更新插件' : '安装插件').click()
  await review(page, { expected: [item.sha256, item.manifest.id, ...item.manifest.requires] })
  await switchPane(page, '已登记插件')
  // Closing review can also mean an unknown or failed write. Check the
  // receipt separately from the following registry read. Never resubmit.
  const confirmation = upgrade ? /^更新插件程序已完成。$/u : /^登记停用的插件已完成。$/u
  const receipt = management(page).getByRole('status').filter({ hasText: confirmation })
  assert(await receipt.isVisible(), 'Plugin publish did not return a successful receipt')
  await card(page, item).getByText('SHA-256 ' + item.sha256, { exact: true }).waitFor()
}

export async function mutate(page, item, action) {
  await button(card(page, item), action).click()
  await review(page, { expected: [item.manifest.id, item.sha256] })
}

export async function bind(page, item, app, instance, capability = 'fixture.read') {
  const panel = management(page)
  await switchPane(page, '能力绑定')
  await panel.getByLabel('能力', { exact: true }).selectOption(capability)
  await panel.getByLabel('应用标识').fill(app)
  if (instance !== 'default') await panel.getByLabel('实例标识').fill(instance)
  await panel.getByLabel('实现', { exact: true }).selectOption(item.manifest.id)
  await button(panel, '预演绑定').click()
  await review(page, { expected: [item.manifest.id, item.sha256, capability, app === 'codex' ? 'Codex' : 'Antigravity'] })
}
