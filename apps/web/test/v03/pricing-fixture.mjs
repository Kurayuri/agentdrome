// Local synthetic SQLite content is only selected via a file input. The host
// ledger is opened read-only for independent verification after each action.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'

export const model = 'd08-synthetic-model'
export const approved = ['pricing.read', 'pricing.compare', 'pricing.edit', 'pricing.rules',
  'pricing.network', 'pricing.directory', 'pricing.import', 'pricing.reprice']
export const panel = page => management(page).getByRole('region', { name: '价格与重计价', exact: true })
export const field = (page, label) => panel(page).getByLabel(label, { exact: true })
export const click = (page, name) => button(panel(page), name).click()

export async function open(page, name = '手工费率') {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  if (!await panel(page).isVisible()) await button(management(page), '价格与重计价').click()
  await click(page, name)
  const verify = button(panel(page), '再次验证身份')
  const fieldName = { 手工费率: '费率模型', 导入旧账本: '旧账本 SQLite 副本', 历史重计价: '历史模型' }[name]
  if (fieldName) await field(page, fieldName).or(verify).first().waitFor()
  if (await verify.isVisible()) {
    await verify.click()
    await verify.waitFor({ state: 'hidden' })
  }
}

export async function save(page, input = '2', cancel = false) {
  await open(page)
  await field(page, '费率模型').fill(model)
  await field(page, '未缓存输入单价').fill(input)
  await field(page, '输出单价').fill('4')
  await click(page, '预演保存费率')
  await review(page, { expected: ['pricing.edit', model, '后续计价'], cancel })
  if (cancel) return
  const row = panel(page).getByRole('row').filter({ hasText: model })
  await row.waitFor()
  assert((await row.innerText()).includes('未知'))
}

export async function quote(page, { policy = 'litellm', name = model, cache = '0', provider = 'openai', tier = '' } = {}) {
  await open(page, '试算与比较')
  await field(page, '试算模型').fill(name)
  await field(page, '试算供应商').fill(provider)
  await field(page, '试算档位').fill(tier)
  await field(page, '未缓存输入 Token').fill('1000000')
  await field(page, '缓存读取 Token').fill(cache)
  await panel(page).getByRole('combobox', { name: '比较实现' }).selectOption(policy)
  await click(page, '核对报价')
  const current = panel(page).getByRole('article', { name: '生效报价' })
  const comparison = panel(page).getByRole('article', { name: '比较报价' })
  await Promise.all([current.waitFor(), comparison.waitFor()])
  return [await current.innerText(), await comparison.innerText()]
}

export async function directory(page, policy = 'litellm') {
  await open(page, '目录与规则')
  await panel(page).getByRole('combobox', { name: '目录实现' }).selectOption(policy)
  await field(page, '查询目录模型').fill(model)
  await click(page, '核对目录')
  await panel(page).getByText('请求 ' + model, { exact: false }).waitFor()
}

export function snapshot(cleanup, prefix = 'd08') {
  const dir = mkdtempSync(join(tmpdir(), 'agentdrome-pricing-'))
  cleanup(() => rmSync(dir, { recursive: true, force: true }))
  const path = join(dir, 'synthetic.sqlite')
  const db = new DatabaseSync(path)
  try {
    db.exec('CREATE TABLE proxy_request_logs(app_type TEXT, request_id TEXT, created_at INTEGER, model TEXT, input_tokens INTEGER, output_tokens INTEGER, total_cost_usd TEXT)')
    const write = db.prepare('INSERT INTO proxy_request_logs VALUES (?,?,?,?,?,?,?)')
    write.run('codex', prefix + '-known', 1738000100, model, 1000000, 0, '7.25')
    write.run('codex', prefix + '-missing', 1738000101, model, 1000000, 0, null)
    write.run('codex', prefix + '-absent', 1738000102, model + '-absent', 1000, 0, null)
    db.exec("CREATE TABLE private_metadata(ignored TEXT); INSERT INTO private_metadata VALUES ('unrelated-private-column')")
  } finally {
    db.close()
  }
  return { path, digest: createHash('sha256').update(readFileSync(path)).digest('hex') }
}

export function ledger(host) {
  const path = join(host.state, 'data/telemetry/ledger.db')
  if (!existsSync(path)) return []
  const db = new DatabaseSync(path, { readOnly: true, timeout: 3000 })
  try {
    return db.prepare("SELECT body FROM entries WHERE app='codex' AND model IN (?,?) ORDER BY at,id").all(model, model + '-absent')
      .map(row => JSON.parse(row.body).metric.usage)
  } finally {
    db.close()
  }
}

export async function stage(page, { path, digest }) {
  await open(page, '导入旧账本')
  await field(page, '旧账本 SQLite 副本').setInputFiles(path)
  await click(page, '核准暂存')
  await review(page, { expected: ['pricing.import', digest, '敏感数据'], privateText: path })
  await field(page, '合并已核实账本').check()
}

export async function merge(page, { digest }, { cancel, duplicate } = {}) {
  await click(page, '预演合并账本')
  await review(page, { cancel, expected: [digest, '完整历史用量', 'cc_switch'], privateText: 'unrelated-private-column' })
  if (cancel) return
  await panel(page).getByText(duplicate ? /已合并账本 · 新增 0 .*重复 3/ : /已合并账本 · 新增 3/).waitFor()
}

export async function reprice(page, name = model) {
  await open(page, '历史重计价')
  await field(page, '历史模型').fill(name)
  await click(page, '预演历史重计价')
  await page.getByRole('dialog', { name: '核对管理操作', exact: true }).waitFor()
}


async function factors(page) {
  const tier = 'expedited'
  const provider = 'd08-synthetic-provider'
  const definitions = [
    ['tier_multipliers', '倍率模型', model, '1.5', model + '@' + tier],
    ['provider_multipliers', '供应商标识', provider, '2', provider],
  ]
  for (const [id, label, key, value, expected] of definitions) {
    await panel(page).getByRole('combobox', { name: '规则组' }).selectOption(id)
    await field(page, label).fill(key)
    if (id === 'tier_multipliers') await field(page, '倍率档位').fill(tier)
    await field(page, '倍率').fill(value)
    await click(page, '预演更新规则')
    await review(page, { expected: ['pricing.rules', expected, value] })
  }
  const prices = await quote(page, { tier, provider })
  assert(prices.every(text => text.includes('估算 6 美元') && text.includes('档位 ×1.5') && text.includes('供应商 ×2')))
  await directory(page)
  for (const [id, , , , expected] of definitions) {
    await panel(page).getByRole('combobox', { name: '规则组' }).selectOption(id)
    await button(panel(page).getByRole('row').filter({ hasText: expected }), '移除规则').click()
    await review(page, { expected: ['pricing.rules', expected] })
  }
}

// Returning to the bundled version and removing the test rule/override keeps
// later analysis workflows on the original live price book.
export async function lifecycle(page, policy, digest) {
  const builtin = policy === 'litellm'
  const identity = digest ? [policy, digest] : [policy]
  await directory(page, policy)
  await click(page, '预演合并生效手工表')
  await review(page, { expected: [...identity, 'litellm', ...(builtin ? ['当前已绑定此实现'] : [model])] })
  await panel(page).getByRole('row').filter({ hasText: model }).waitFor()

  if (builtin) await factors(page)
  const rules = policy === 'price-rules'
  const key = policy + '-alias'
  await panel(page).getByRole('combobox', { name: '规则组' }).selectOption(rules ? 'patterns' : 'aliases')
  await field(page, rules ? '模型模式' : '请求模型').fill(key)
  await field(page, '计价模型').fill(model)
  await click(page, '预演更新规则')
  await review(page, { expected: [...identity, key, model] })
  const aliased = await quote(page, { policy, name: rules ? key + '-test' : key })
  assert(aliased[0].includes(builtin ? '估算 2 美元' : '金额未知') && aliased[1].includes('估算 2 美元'))
  assert(aliased[1].includes(model))

  console.log('[pricing] Inline catalog, rollback and remove override for ' + policy)
  await directory(page, policy)
  await panel(page).getByRole('combobox', { name: '规则组' }).selectOption(rules ? 'patterns' : 'aliases')
  await button(panel(page).getByRole('row').filter({ hasText: key }), '移除规则').click()
  await review(page, { expected: [...identity, key] })
  const catalog = { [model]: { litellm_provider: 'synthetic', input_cost_per_token: '0.000003', output_cost_per_token: '0.000007' } }
  await field(page, '离线价目文件').setInputFiles({
    name: 'catalog.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(catalog)),
  })
  await click(page, '预演切换目录')
  await review(page, { expected: [...identity, 'inline', '保留手工覆盖'] })
  await panel(page).getByText(/来源 inline · 1 个模型/).waitFor()
  const row = panel(page).getByRole('row').filter({ hasText: model })
  await button(row, '取消覆盖').click()
  await review(page, { expected: [model, ...identity] })
  const changed = await quote(page, { policy })
  assert(changed[0].includes(builtin ? '估算 3 美元' : '估算 2 美元') && changed[1].includes('估算 3 美元'))
  await directory(page, policy)
  await panel(page).getByRole('combobox', { name: '切换来源' }).selectOption('previous')
  await click(page, '预演切换目录')
  await review(page, { expected: [...identity, 'previous'] })
  await panel(page).getByText(/来源 seed-/).waitFor()
  await click(page, '预演联网刷新')
  await review(page, { expected: [...identity, 'https://raw.githubusercontent.com/BerriAI/'], cancel: true })
  await management(page).getByText('预演已取消，未执行变更。').waitFor()
  assert((await quote(page, { policy }))[1].includes('金额未知'))
}
