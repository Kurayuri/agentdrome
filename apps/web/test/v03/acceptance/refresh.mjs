// E03–E05. The target, hub and earlier fixtures survive this whole step.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { mutate, open, publish } from '../plugins-fixture.mjs'
import { calls } from '../operations-fixture.mjs'
import { measureWithFixture, panel, prepareOptional, selectTarget } from '../refresh-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { state } from './evidence.mjs'

export const grants = ['refresh.read', 'refresh.network', 'refresh.record', 'refresh.usage',
  'plugins.read', 'plugins.execute', 'plugins.install', 'plugins.lifecycle']

export function prepare(ctx) {
  ctx.optional = prepareOptional(ctx.host)
}

export function samples(host, kind, app) {
  const file = join(host.state, 'data/telemetry/ledger.db')
  if (!existsSync(file)) return []
  const db = new DatabaseSync(file, { readOnly: true, timeout: 2000 })
  try {
    return db.prepare('SELECT body FROM reported WHERE kind = ? AND app = ?').all(kind, app)
      .map(row => JSON.parse(row.body))
  } finally { db.close() }
}

export function usageFile(host, id, timestamp, tokens = 17, model = 'w16-synthetic') {
  const lines = [
    { type: 'session_meta', payload: { id } },
    { type: 'turn_context', payload: { model } },
    { type: 'event_msg', payload: { type: 'user_message', message: 'private-refresh-text' } },
    { type: 'event_msg', payload: { type: 'token_count',
      info: { last_token_usage: { input_tokens: tokens + 3, cached_input_tokens: 3, output_tokens: 4 } } } },
  ]
  const path = join(host.home, '.codex/sessions/rollout-' + id + '.jsonl')
  writeFileSync(path, lines.map(line => JSON.stringify({ timestamp, ...line }) + '\n').join(''), { mode: 0o600 })
  return path
}

async function recordUsage(ctx) {
  const { host, evidence, page, optional } = ctx
  const usage = () => samples(host, 'usage', 'codex').filter(row => row.metric.usage.model === 'w16-synthetic')
  const before = usage().length
  usageFile(host, 'w16-refresh', new Date().toISOString())
  const ui = await panel(page)
  await ui.getByText(/本机用量/).first().waitFor()
  assert.equal(usage().length, before)
  const scan = async () => {
    await button(ui, '扫描用量并入账').click()
    await review(page, { expected: ['不查询配额'], privateText: host.home })
    await ui.getByText(/本次处理 .* 条 · 冲突/).waitFor()
  }
  await scan()
  await scan()
  assert.equal(usage().length, before + 1)
  assert(!JSON.stringify(usage()).includes('private-refresh-text'))
  const item = usage().find(row => row.metric.usage.input === 17).metric.usage
  assert.deepEqual([item.input, item.cache_read, item.output], [17, 3, 4])
  evidence('E05', '进入页面不采集，重复手动扫描沿用已确认的游标', '两次扫描只新增一条 Codex 记录，计量 17、3、4，不含正文')

  await open(page)
  const option = management(page).getByRole('article').filter({ hasText: optional.sha256 })
  await button(option, '核对目录程序').click()
  await review(page, { expected: [optional.sha256, 'usage-claude'] })
  await publish(page, optional)
  await mutate(page, optional, '启用插件')
  await closeManagement(page)
  await panel(page)
  await ui.getByRole('combobox', { name: '采集应用' }).selectOption('claude')
  await ui.getByText(/usage-claude.*单应用来源/).waitFor()
  assert(await button(ui, '同步原生配额并入账').isDisabled())
  const prior = samples(host, 'usage', 'claude').length
  await scan()
  const rows = samples(host, 'usage', 'claude')
  assert.equal(rows.length, prior + 1)
  assert(rows.some(row => row.metric.usage.input === 12 && row.metric.usage.output === 7))
  assert(!JSON.stringify(rows).includes('private-optional-content'))
  evidence('E05', '从目标的可信目录核准并启用可选来源', 'Claude Code 仅新增一条用量，未开放原生配额')
  return ui
}

async function quota(ctx, ui) {
  const { host, page, evidence } = ctx
  const observed = () => samples(host, 'quota', 'agy')
  const previous = observed()
  const baseline = previous.length
  const hits = calls(host)
  const assertCount = (network, rows) => {
    assert.equal(calls(host), hits + network)
    assert.equal(observed().length, baseline + rows)
  }
  const app = ui.getByRole('combobox', { name: '采集应用' })
  await app.selectOption('agy')
  const status = ui.getByRole('region', { name: '配额观测' })
  const row = status.getByRole('row').filter({ hasText: 'native:current' })
  const target = await selectTarget(ui, { record: false })
  const revision = (await target.innerText()).match(/完整修订 ([a-f0-9]{64})/)[1]
  assertCount(0, 0)
  await button(target.getByRole('row').filter({ hasText: '当前原生登录' }), '仅查询不入账').click()
  await review(page, { expected: ['不写入历史', revision] })
  await ui.getByRole('status', { name: '本次回执' }).getByText('已用 25%').waitFor()
  assertCount(1, 0)
  const record = async () => button(await selectTarget(ui), '刷新所选并入账').click()
  await record()
  await page.getByRole('dialog', { name: '核对管理操作' }).getByText('联网并记录').waitFor()
  const marker = join(host.home, 'signed-out')
  writeFileSync(marker, '', { flag: 'wx' })
  try {
    await review(page)
    await management(page).getByRole('alert').first().waitFor()
    assertCount(1, 0)
  } finally { unlinkSync(marker) }
  await record()
  await review(page, { expected: ['联网并记录', revision] })
  await row.getByText('已用 25%').waitFor()
  assertCount(2, 1)
  // A previous scheduled observation may have the same revision and status.
  const known = new Set(previous.map(row => row.metric.quota.id))
  const added = observed().filter(row => !known.has(row.metric.quota.id))
  assert.equal(added.length, 1)
  const [sample] = added
  const node = state(ctx.target, 'identity').id
  assert.equal(sample.node, node)
  assert.equal(sample.metric.quota.target_v2.revision, revision)
  assert.equal(sample.metric.quota.status, 'ok')
  evidence('E04', '单次查询不入账，预演后身份变化使旧选择失效，重新核准后只记录一次',
    '目标实际请求两次，旧预演未联网，同修订新增一条成功观测')

  const limited = join(host.home, 'throttled')
  writeFileSync(limited, '', { flag: 'wx' })
  try {
    await record()
    await review(page, { expected: [revision] })
    await row.getByText('请求受限', { exact: true }).waitFor()
    await row.getByText('已用 25%').waitFor()
    await button(ui, '回读本地记录').click()
    await row.getByText('已用 25%').waitFor()
    assertCount(3, 2)
  } finally { unlinkSync(limited) }
  evidence('E03', '查询失败仍显示同修订上次成功值，回读不发起配额请求',
    '最近查询受限，上次成功已用 25%，共新增两条目标观测')

  await button(ui, '同步原生配额并入账').click()
  await review(page, { expected: ['当前原生登录', '可能联网'] })
  await ui.getByText(/本次处理 1 条观测/).waitFor()
  await status.getByText(/未绑定/).first().waitFor()
  assertCount(4, 3)
  evidence('E05', '手动查询当前原生登录并独立记录', '新增一条无稳定绑定的原生观测，不归给账号')

  const delivered = () => samples(ctx.hub.host, 'quota', 'agy')
    .filter(q => q.node === node && q.metric.quota.id === sample.metric.quota.id)
  await until(() => delivered().length > 0, 'No observation from the target in the hub ledger')
  await ctx.go(ctx.hub)
  await panel(page)
  await app.selectOption('agy')
  const source = ui.getByRole('combobox', { name: '账本来源' })
  const option = source.getByRole('option').filter({ hasText: ctx.target.name })
  await source.selectOption({ label: await option.innerText() })
  assert.equal(await source.inputValue(), node)
  await row.getByText('已用 25%').waitFor()
  assert.deepEqual(delivered().map(q => q.metric.quota), [sample.metric.quota])
  assertCount(4, 3)
  evidence('E03', '在中心本地账本选择目标的来源并核对已投递的唯一观测',
    '按甲的节点 ID 和本次新增的观测 ID 精确匹配一条，中心与甲的观测内容一致，来源切换未追加请求', ctx.hub)
}

export async function run(ctx) {
  const script = join(ctx.host.home, 'agy')
  const prior = existsSync(script) ? readFileSync(script) : undefined
  measureWithFixture(ctx.host)
  try {
    const hits = calls(ctx.host)
    const ui = await recordUsage(ctx)
    assert.equal(calls(ctx.host), hits)
    await quota(ctx, ui)
  } finally {
    if (prior) writeFileSync(script, prior)
    else unlinkSync(script)
  }
}
