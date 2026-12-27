// D06. Read the ordinary console after E03–E05, without reusing a mock
// response as the expected value. Compare the displayed measurements with
// the actual target and hub ledgers and check that a visit stays passive.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { button } from '../identity-fixture.mjs'
import { freeModel } from '../ledger-fixture.mjs'
import { calls } from '../operations-fixture.mjs'
import { until } from '../services-fixture.mjs'
import { inspect } from './evidence.mjs'
import { samples } from './refresh.mjs'

const model = 'w16-synthetic'
const report = page => page.getByRole('combobox', { name: '报表视图' })
const nav = (page, name) => page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
const measured = host => samples(host, 'usage', 'codex').filter(row => row.metric.usage.model === model)

function fingerprint(host) {
  const hash = createHash('sha256')
  for (const { body } of inspect(host, 'data/telemetry/ledger.db', 'SELECT body FROM entries ORDER BY node,kind,app,id'))
    hash.update(body).update('\n')
  return hash.digest('hex')
}

async function scope(page, id, app, model) {
  await button(page, '筛选报表').click()
  const form = page.getByRole('dialog')
  await form.getByLabel('来源节点', { exact: true }).fill(id)
  await form.getByLabel('应用', { exact: true }).fill(app)
  if (model) await form.getByLabel('模型', { exact: true }).fill(model)
  await button(form, '应用筛选').click()
  await page.locator('.report-terms').getByText('来源节点 · ' + id, { exact: true }).waitFor()
}

async function totals(page, item) {
  const cards = page.locator('.report-cards')
  await page.getByRole('row').filter({ hasText: item.model }).first().waitFor()
  await cards.getByText('输出 ' + item.output, { exact: true }).waitFor()
  assert.equal(await cards.locator('dd').first().innerText(), '1')
  assert.equal(await cards.locator('dd').nth(1).innerText(), String(item.input + item.cache_read + item.output))
  assert((await cards.innerText()).includes('读取 ' + item.cache_read + ' · 写入 0'))
  const amount = cards.locator('dd').last()
  if (item.cost_kind === 'unknown') {
    assert.equal(item.cost_usd ?? null, null)
    assert.equal(await amount.innerText(), '未计价')
    await cards.getByText('1 次费用未知', { exact: true }).waitFor()
  } else {
    assert.deepEqual([item.cost_kind, item.cost_usd], ['recorded', '0'])
    assert.equal(await amount.innerText(), '$0.00')
    assert.equal(await cards.getByText(/次费用未知/).count(), 0)
  }
  const details = page.locator('.reports > .report-query')
  await details.locator('summary').click()
  const query = JSON.parse(await details.locator('pre').innerText())
  await details.locator('summary').click()
  assert.equal(query.model, item.model)
  assert.equal(query.app, 'codex')
  assert(query.from < query.to)
}

export async function run(ctx) {
  const { page, host, hub, development, evidence } = ctx
  const [row] = measured(host)
  assert(row, 'D06 requires the browser-created E05 record, include refresh in --only')
  const item = row.metric.usage
  assert.deepEqual([item.input, item.cache_read, item.output], [17, 3, 4])
  await until(() => measured(hub.host).some(entry => entry.id === row.id), 'E05 delivery to hub')
  const before = () => [calls(host), development?.server.calls.length, fingerprint(host)]
  const saved = before()
  const reads = new Set()
  const unexpected = []
  const observe = request => {
    const path = new URL(request.url()).pathname
    if (path.endsWith('/invoke')) reads.add(request.postDataJSON().capability)
    if (path.endsWith('/confirm')) unexpected.push('confirmation')
    if (path.endsWith('/management') && ['preview', 'confirm'].includes(request.postDataJSON().command.type))
      unexpected.push('management')
  }
  page.on('request', observe)
  try {
    await nav(page, '分析看板')
    await report(page).selectOption('usage')
    await scope(page, row.node, 'codex', model)
    await totals(page, item)
    await button(page.locator('.report-drill'), '详情').first().click()
    const detail = page.getByRole('dialog')
    await detail.getByText('计量明细').waitFor()
    assert(!(await detail.innerText()).includes('private-refresh-text'))
    await button(detail, '关闭').click()
    await page.getByLabel('分组方式').selectOption('node')
    await page.getByRole('heading', { name: '跨机费用对比' }).waitFor()
    await report(page).selectOption('quota')
    await scope(page, row.node, 'agy')
    await page.getByRole('heading', { name: '周期对比' }).waitFor()
    await page.getByText(/不预测/).first().waitFor()
    await nav(page, '用量与配额')
    await button(page, '核账与排除原因').click()
    await detail.getByText(/仅会话.*仅网关/).waitFor()
    await button(detail, '关闭').click()
    await button(page, '网关实测').click()
    await page.getByRole('heading', { name: '网关用量' }).waitFor()
    await page.getByText(/同一请求.*两侧不能相加/).waitFor()
    if (development) await page.getByText(development.model, { exact: true }).first().waitFor()
    await ctx.go(hub)
    await nav(page, '分析看板')
    await report(page).selectOption('usage')
    await scope(page, row.node, 'codex', model)
    await totals(page, item)
    const copy = measured(hub.host).filter(entry => entry.id === row.id)
    assert.equal(copy.length, 1)
    assert.deepEqual(copy[0].metric.usage, item)
    if (ctx.restoredZero) {
      const free = samples(hub.host, 'usage', 'codex').filter(sample =>
        sample.node === row.node && sample.metric.usage.model === freeModel)
      assert.equal(free.length, 1)
      await scope(page, row.node, 'codex', freeModel)
      await totals(page, free[0].metric.usage)
      evidence('D06', '相同用量下区分缺价与明确的零金额',
        '未定价的请求显示未计价及 1 次费用未知。经备份恢复的零金额记录显示 $0.00，没有未知提示。', hub)
    }
    for (const key of ['analysis.usage', 'analysis.quota', 'telemetry.history', 'telemetry.summary',
      'telemetry.quota', 'telemetry.reconcile']) assert(reads.has(key), 'Missing ' + key)
    assert.deepEqual(unexpected, [])
    assert(![...reads].some(name => /collect|refresh|reprice|sync|dispatch/.test(name)))
    assert.deepEqual(before(), saved)
    evidence('D06', '中心按节点、模型和应用筛选后与原账本逐项核对，网关与会话分开',
      '甲及中心均显示同一条会话请求，24 个 Token（输入 17、缓存读取 3、输出 4）。配额样本不足不预测，核账区分两侧，原账本摘要与客户端、上游请求次数未变', hub)
  } finally {
    page.off('request', observe)
  }
}
