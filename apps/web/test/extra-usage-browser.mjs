import assert from 'node:assert/strict'
import { existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

const clients = ['Claude Code', 'Gemini CLI', 'OpenCode', 'Pi', 'Grok Build']

function grokLog(node) {
  const dir = join(dirname(node.state), '.grok/sessions/demo/s2')
  mkdirSync(dir, { recursive: true })
  const turn = {
    method: '_x.ai/session/update',
    timestamp: Math.floor(Date.now() / 1000),
    params: {
      update: {
        sessionUpdate: 'turn_completed',
        prompt_id: 'prompt1',
        text: 'PRIVATE_TEST_PAYLOAD',
        usage: {
          modelUsage: {
            'grok-demo': { inputTokens: 21, outputTokens: 24, cachedReadTokens: 7, modelCalls: 2 },
          },
        },
      },
    },
  }
  writeFileSync(join(dir, 'updates.jsonl'), JSON.stringify(turn) + '\n')
}

// Always use a fresh HOME. This observation must never change other tests' totals.
async function start(browser, node, id) {
  await node.serve()
  const link = node.command('ui')
  const origin = new URL(link).origin
  assert.equal(new URL(link).hostname, '127.0.0.1')
  const page = await browser.newPage({ locale: 'zh-CN', serviceWorkers: 'block' })
  const errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.setDefaultTimeout(10000)
  await page.route('**/*', route =>
    new URL(route.request().url()).origin === origin ? route.continue() : route.abort())
  const nav = (name) => page.getByRole('navigation').getByRole('link', { name, exact: true }).click()
  const button = (name, section = page) => section.getByRole('button', { name, exact: true })
  const modal = page.getByRole('dialog')
  const cache = join(node.state, 'data', id)
  function unchanged() {
    assert(!existsSync(cache) || readdirSync(cache).length === 0, 'Unexpected background transcript scan')
    assert.equal(node.json('invoke', 'telemetry.summary').result.requests, 0)
  }
  const matrix = page.getByRole('region', { name: '应用能力' })
  const row = app => matrix.getByRole('row').filter({ has: page.getByText(app, { exact: true }) })
  return { page, link, nav, matrix, row, button, modal, unchanged, errors }
}

export async function verifySingleUsage(browser, node, binary) {
  grokLog(node)
  const directory = join(dirname(node.state), '.claude/projects/demo')
  mkdirSync(directory, { recursive: true })
  const event = {
    type: 'assistant', timestamp: new Date().toISOString(),
    message: {
      id: 'msg_example', model: 'claude-demo', content: 'PRIVATE_TEST_PAYLOAD',
      stop_reason: 'end_turn',
      usage: { input_tokens: 12, output_tokens: 7, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 },
    },
  }
  writeFileSync(join(directory, 'sample.jsonl'), JSON.stringify(event) + '\n')
  writeFileSync(join(directory, 'partial.jsonl'), '{"type":"assistant",')
  const id = 'usage-claude'
  node.json('plugin', 'install', binary, '--trust')
  const { page, link, nav, matrix, row, button, modal, unchanged, errors } = await start(browser, node, id)
  try {
    await page.goto(link)
    await nav('节点管理')
    await matrix.getByText('安装与权限说明').click()
    const select = matrix.getByLabel('查看采集器说明')
    await matrix.getByText('./agentdrome plugin enable usage-claude --apply', { exact: true }).waitFor()
    assert.equal(await row('Claude Code').getByText('不可用', { exact: true }).count(), 4)
    await page.setViewportSize({ width: 360, height: 800 })
    for (const plugin of ['usage-grokbuild', 'extra-usage']) {
      await select.selectOption(plugin)
      await matrix.getByText('./agentdrome plugin install ./agentdrome-' + plugin + ' --trust', { exact: true }).waitFor()
      assert(await matrix.evaluate((el) => [el, ...el.querySelectorAll('details, select, dd, td')].every(
        (item) => item.scrollWidth <= item.clientWidth + 1)), 'Narrow collector instructions overflow')
    }
    await page.setViewportSize({ width: 1366, height: 900 })
    unchanged()
    await nav('插件管理')
    const entry = page.locator('article.plugin').filter({ hasText: id })
    await button('启用', entry).click()
    await button('预览操作', modal).click()
    await button('确认执行', modal).click()
    await button('关闭窗口', modal).click()
    await button('停用', entry).waitFor()
    await nav('节点管理')
    await row('Claude Code').getByText(id, { exact: true }).waitFor()
    await row('Claude Code').getByText('可采集', { exact: true }).waitFor()
    assert.equal(await row('Claude Code').getByText('不可用', { exact: true }).count(), 3)
    for (const app of clients.slice(1))
      assert.equal(await row(app).getByText('不可用', { exact: true }).count(), 4)
    await matrix.getByText('安装与权限说明').click()
    await matrix.getByText('./agentdrome plugin disable usage-claude --apply', { exact: true }).waitFor()
    await nav('用量与配额')
    await button('同步 Claude Code').waitFor()
    for (const app of clients.slice(1)) assert.equal(await button('同步 ' + app).count(), 0)
    await button('同步 Claude Code').click()
    assert.equal(await modal.locator('input[name="quota"]').count(), 0)
    await button('预览操作', modal).click()
    await modal.getByText(id, { exact: true }).waitFor()
    unchanged()
    await button('确认执行', modal).click()
    await button('关闭窗口', modal).click()
    await page.getByText('部分默认会话无法核实', { exact: true }).waitFor()
    const { records } = node.json('invoke', 'telemetry.history').result
    assert.deepEqual(records.map((row) => [row.app, row.input, row.output]), [['claude', 12, 7]])
    assert(!JSON.stringify(records).includes('PRIVATE_TEST_PAYLOAD'))
    assert(!existsSync(join(node.state, 'data/usage-grokbuild')))
    assert.deepEqual(errors, [])
  } finally {
    await page.close()
  }
}

export async function verifyCollectorBinding(browser, node, single, bundle) {
  for (const [id, program] of [['usage-claude', single], ['extra-usage', bundle]]) {
    node.json('plugin', 'install', program, '--trust')
    node.json('plugin', 'enable', id, '--apply')
  }
  const { page, link, nav, row, button, modal, unchanged, errors } = await start(browser, node, 'usage-claude')
  try {
    await page.goto(link)
    await nav('节点管理')
    await row('Claude Code').getByText('需核对绑定', { exact: true }).waitFor()
    await row('Grok Build').getByText('extra-usage', { exact: true }).waitFor()
    await nav('用量与配额')
    await button('同步 Grok Build').waitFor()
    assert.equal(await button('同步 Claude Code').count(), 0)
    unchanged()
    await nav('插件管理')
    await button('选择 usage-claude').click()
    await button('预览操作', modal).click()
    await button('确认执行', modal).click()
    await button('关闭窗口', modal).click()
    await nav('节点管理')
    await row('Claude Code').getByText('usage-claude', { exact: true }).waitFor()
    await row('Grok Build').getByText('extra-usage', { exact: true }).waitFor()
    await nav('用量与配额')
    await button('同步 Claude Code').click()
    await button('预览操作', modal).click()
    await modal.getByText('usage-claude', { exact: true }).waitFor()
    assert.equal(await modal.getByText('extra-usage', { exact: true }).count(), 0)
    assert.deepEqual(errors, [])
  } finally {
    await page.close()
  }
}

export async function verifyExtraUsage(browser, node, binary) {
  grokLog(node)
  node.json('plugin', 'install', binary, '--trust')
  node.json('plugin', 'enable', 'extra-usage', '--apply')
  const { page, link, nav, matrix, row, button, modal, unchanged, errors } = await start(browser, node, 'extra-usage')
  try {
    await page.goto(link)
    await nav('节点管理')
    for (const app of clients) {
      await row(app).getByText('可采集', { exact: true }).waitFor()
      assert.equal(await row(app).getByText('不可用', { exact: true }).count(), 3)
    }
    await page.setViewportSize({ width: 390, height: 844 })
    assert(await matrix.evaluate((element) => Array.from(element.querySelectorAll('td')).every((cell) =>
      cell.scrollWidth <= cell.clientWidth + 1)), 'Mobile capability matrix overflow')
    await page.setViewportSize({ width: 1366, height: 900 })
    await nav('用量与配额')
    await page.getByLabel('筛选应用').selectOption('grokbuild')
    await page.getByLabel('筛选计量来源').selectOption('grok_session')
    await button('刷新').click()
    await page.getByText('所选时段暂无用量记录').waitFor()
    unchanged()
    await button('同步 Grok Build').click()
    assert.equal(await modal.locator('input[name="quota"]').count(), 0)
    await button('预览操作', modal).click()
    await modal.getByText('extra-usage', { exact: true }).waitFor()
    unchanged()
    await button('确认执行', modal).click()
    await button('关闭窗口', modal).click()
    await page.getByText(/总数中包含 1 条 Grok Build/).waitFor()
    await page.getByRole('columnheader', { name: '计量总数' }).waitFor()
    await button('计量明细').click()
    await modal.getByText(/提示词 × 模型/).waitFor()
    assert(!(await modal.textContent()).includes('PRIVATE_TEST_PAYLOAD'))
    await button('关闭', modal).click()
    await nav('分析看板')
    await button('筛选报表').click()
    await modal.locator('input[name="app"]').fill('grokbuild')
    await modal.locator('input[name="source"]').fill('grok_session')
    await button('应用筛选', modal).click()
    await page.getByText(/总数中包含 1 条 Grok Build/).waitFor()
    await page.locator('.report-drill').getByText('提示词 × 模型', { exact: true }).waitFor()
    assert.equal(await page.getByLabel('趋势指标').locator('option:checked').textContent(), '计量总数')
    await page.getByLabel('报表视图').selectOption('performance')
    await page.getByText(/性能统计已排除 1 条 Grok Build/).waitFor()
    await nav('插件管理')
    const entry = page.locator('article.plugin').filter({ hasText: 'extra-usage' })
    await button('停用', entry).click()
    await button('预览操作', modal).click()
    await button('确认执行', modal).click()
    await button('关闭窗口', modal).click()
    await button('启用', entry).waitFor()
    await nav('用量与配额')
    await page.getByLabel('筛选应用').selectOption('grokbuild')
    await button('计量明细').waitFor()
    assert.equal(await button('同步 Grok Build').count(), 0)
    assert.deepEqual(errors, [])
  } finally {
    await page.close()
  }
}
