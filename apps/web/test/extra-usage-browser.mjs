import assert from 'node:assert/strict'
import { existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

// Always use a fresh HOME. This observation must never change other tests' totals.
export async function verifyExtraUsage(browser, node, binary) {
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
  node.json('plugin', 'install', binary, '--trust')
  node.json('plugin', 'enable', 'extra-usage', '--apply')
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
  const cache = join(node.state, 'data/extra-usage')
  function unchanged() {
    assert(!existsSync(cache) || readdirSync(cache).length === 0, 'Unexpected background transcript scan')
    assert.equal(node.json('invoke', 'telemetry.summary').result.requests, 0)
  }
  try {
    await page.goto(link)
    await nav('节点管理')
    const matrix = page.getByRole('region', { name: '应用能力' })
    for (const app of ['Claude Code', 'Gemini CLI', 'OpenCode', 'Pi', 'Grok Build']) {
      const row = matrix.getByRole('row').filter({ has: page.getByText(app, { exact: true }) })
      await row.getByText('可采集', { exact: true }).waitFor()
      assert.equal(await row.getByText('不可用', { exact: true }).count(), 3)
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
