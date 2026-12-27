// B08 uses only public UI operations. Compare the resulting records, the
// synthetic daemon's writes and upstream call count outside the browser.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { button } from '../identity-fixture.mjs'
import { closeManagement, review } from '../pairing-fixture.mjs'
import { openProviders } from '../providers-fixture.mjs'
import { accounts, openCatalog, snapshot, upload } from './accounts-fixture.mjs'
import { inspect } from './evidence.mjs'

function providers(host) {
  return inspect(host, 'data/providers/providers.sqlite3', 'SELECT data FROM providers WHERE assigned = 0')
    .map(row => JSON.parse(row.data))
}

async function ccSwitch(ctx) {
  const { page, host } = ctx
  const config = JSON.stringify({
    config: 'model="fixture-model"\nmodel_provider="relay"\n[model_providers.relay]\nbase_url="https://fixture.invalid/v1"\nwire_api="responses"',
  })
  const file = snapshot(host, 'cc-switch', `
    CREATE TABLE providers(app_type TEXT, id TEXT, name TEXT, settings_config TEXT);
    INSERT INTO providers VALUES ('codex','old-id','W16 旧目录','${config}');
  `)
  await upload(ctx, await openCatalog(page), file, 'cc-switch')
  const item = providers(host).find(p => p.name === 'W16 旧目录')
  assert(item && item.model === 'fixture-model' && item.base_url === 'https://fixture.invalid/v1')
  assert(accounts(host).some(a => a.id === item.account_id && a.status !== 'ready'))
  await closeManagement(page)
}

async function transfer(ctx) {
  const { page, host, development: { name, model, endpoint, credential } } = ctx
  const panel = await openProviders(page)
  const source = providers(host).find(row => row.name === name)
  await button(panel, '添加 API 账号').click()
  await button(panel, '套用 OpenAI Responses').click()
  assert.equal(await panel.getByLabel('上游协议').inputValue(), 'responses')
  assert.match(await panel.getByLabel('上游地址').inputValue(), /^https:\/\/api\.openai\.com/)
  await button(panel, '放弃编辑').click()
  await button(panel, '公开配置').click()
  const bundle = panel.getByRole('article', { name: '公开清单' })
  await bundle.getByRole('checkbox', { name: new RegExp(name) }).check()
  const wait = page.waitForEvent('download')
  await button(bundle, '导出所选配置').click()
  const file = await wait
  const contents = readFileSync(await file.path(), 'utf8')
  await file.delete()
  assert(!contents.includes(credential) && !contents.includes(source.account_id))
  const exported = JSON.parse(contents)
  assert.deepEqual(exported, { schema: 1, records: [{ app: 'codex', name, model, protocol: 'responses', base_url: endpoint }] })
  const input = bundle.getByLabel('公开供应商清单')
  const choose = async row => {
    await input.setInputFiles({ name: 'metadata.json', mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({ schema: 1, records: [row] })) })
    await button(bundle, '检查并预演导入').click()
  }
  await choose({ ...exported.records[0], account_id: source.account_id })
  await bundle.getByText(/不含账号、密钥或额外字段/).waitFor()
  const imported = 'W16 清单副本'
  await choose({ ...exported.records[0], name: imported })
  await review(page, { expected: [imported, 'providers.exchange'], privateText: credential })
  await panel.getByText(/已迁入 1 项公开配置/).waitFor()
  const entry = providers(host).find(row => row.name === imported)
  assert(entry && entry.account_id !== source.account_id)
  assert(accounts(host).some(a => a.id === entry.account_id && a.status !== 'ready'))
  await panel.getByLabel('来源供应商').selectOption(source.id)
  await panel.getByLabel('目录模型').selectOption(model)
  await panel.getByLabel('模型显示别名').fill('W16 模型别名')
  await button(panel, '预演别名变更').click()
  await review(page, { expected: ['W16 模型别名', model, 'providers.exchange'] })
  await panel.getByLabel('目录模型').getByRole('option', { name: /W16 模型别名/ }).waitFor({ state: 'attached' })
  await panel.getByLabel('目录模型').selectOption(model)
  await panel.getByLabel('模型显示别名').fill('')
  await button(panel, '预演别名变更').click()
  await review(page, { expected: ['W16 模型别名', model] })
  await panel.getByLabel('目录模型').getByRole('option', { name: model, exact: true }).waitFor({ state: 'attached' })
  const copy = 'W16 复用配置'
  await panel.getByLabel('复用到本机 API 账号').selectOption(source.account_id)
  await panel.getByLabel('新供应商名称').fill(copy)
  await button(panel, '预演复用配置').click()
  await review(page, { expected: [copy, endpoint, 'providers.exchange'], privateText: credential })
  await panel.getByText(/已复用配置到/).waitFor()
  const clone = providers(host).find(p => p.name === copy)
  assert(clone && clone.account_id === source.account_id && clone.id !== source.id)
  await button(panel, '供应商目录').click()
  for (const label of [copy, imported, 'W16 旧目录']) {
    const row = panel.getByRole('article', { name: label, exact: true })
    await button(row, '移除供应商').click()
    await review(page, { expected: ['providers.catalog', label] })
    await row.waitFor({ state: 'hidden' })
  }
  assert.deepEqual(providers(host).find(row => row.name === name), source)
  await closeManagement(page)
}

async function defaults(ctx) {
  const { page, host, development: { name, endpoint, credential } } = ctx
  const panel = await openProviders(page, '原生默认')
  const reauth = button(panel, '再次验证身份')
  if (await reauth.isVisible()) await reauth.click()
  const writes = () => ctx.native.writes('config/batchWrite')
  const before = writes()
  const subscription = 'W16 默认订阅'
  await button(panel, '套用 Codex 订阅').click()
  assert.equal(await panel.getByLabel('订阅名称').inputValue(), 'Codex 订阅')
  const select = panel.getByLabel('已核实的订阅账号')
  await select.selectOption(await select.getByRole('option', { name: /W16 开发账号/ }).getAttribute('value'))
  await panel.getByLabel('订阅名称').fill(subscription)
  await panel.getByLabel('订阅模型').fill('fixture-subscription')
  await button(panel, '预演登记订阅').click()
  await review(page, { expected: [subscription, 'providers.exchange'], privateText: host.home })
  const native = panel.getByRole('article', { name: subscription, exact: true })
  await button(native, '设为受管 CLI 默认').click()
  await review(page, { expected: [subscription, 'providers.activate'], privateText: host.home })
  await panel.getByText('受管 CLI · W16 默认订阅 · 修订 1').waitFor()
  assert(await button(native, '移除订阅供应商').isDisabled())
  await button(panel, '清除受管 CLI 选择').click()
  await review(page, { expected: ['providers.activate'], privateText: host.home })
  await panel.getByText('受管 CLI · 无选择').waitFor()
  assert.equal(writes(), before)
  const api = panel.getByRole('article', { name, exact: true })
  const activate = button(api, '设为新会话默认')
  await activate.click()
  await review(page, { cancel: true, expected: [endpoint, 'providers.activate'], privateText: host.home })
  assert.equal(writes(), before)
  await activate.click()
  await review(page, { expected: [endpoint, 'providers.activate'], privateText: credential })
  const backups = panel.getByRole('region', { name: '默认选择备份' })
  await backups.getByText(/新会话配置/).waitFor()
  assert.equal(writes(), before + 1)
  assert(!(await panel.innerText()).includes(host.home))
  await button(backups, '预演回退选择').first().click()
  await review(page, { expected: ['providers.activate'], privateText: host.home })
  await panel.getByText(/已核实回退结果/).waitFor()
  assert.equal(writes(), before + 2)
  await button(native, '移除订阅供应商').click()
  await review(page, { expected: [subscription, 'providers.exchange'] })
  await native.waitFor({ state: 'hidden' })
  await closeManagement(page)
}

export async function exchange(ctx) {
  const calls = ctx.development.server.calls.length
  await ccSwitch(ctx)
  await transfer(ctx)
  await defaults(ctx)
  assert.equal(ctx.development.server.calls.length, calls)
  ctx.evidence('B08', '公开清单与旧目录迁入、模板、复用、别名和原生选择回退',
    '导出文件只有五个公开字段，额外账号字段在本地拒绝。新增账号均待授权，复用和别名未改变源记录。取消写入零次，启用和回退各一次，未触发上游请求')
}
