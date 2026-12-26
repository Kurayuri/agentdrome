import assert from 'node:assert/strict'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

// No native client, credentials, external resources or live user files.
const marker = 'reader-fixture-739'
const title = '整理周末徒步的行程'
const markup = '<img src="https://reader.invalid/pixel"> [地图](https://reader.invalid/)'
const first = title + '\n\n保留以下示例的换行和缩进。\n    ' + markup
function fixture() {
  const rows = [{ type: 'session_meta', payload: { id: marker } }]
  for (let i = 0; i < 23; i++) {
    const role = i % 2 ? 'assistant' : 'user'
    const text = i === 0 ? first : i === 1
      ? '建议早上从东侧入口出发，先沿溪谷步道到观景台，午后从林荫道返回。'
      : '合成对话第 ' + (i + 1) + ' 条'
    rows.push({
      type: 'response_item',
      payload: {
        type: 'message', role, content: [{ type: role === 'user' ? 'input_text' : 'output_text', text }],
      },
    })
  }
  return rows.map((row, index) => JSON.stringify({ ...row, timestamp: 1718000000 + index })).join('\n') + '\n'
}

export async function verifyReader({ page, hub, button, modal, nav, capture }) {
  const log = join(hub.sessions, 'rollout-' + marker + '.jsonl')
  const original = fixture()
  writeFileSync(log, original, { mode: 0o600, flag: 'wx' })
  await page.goto(hub.command('ui'))
  const calls = []
  let unexpected = false
  const observe = (req) => {
    if (req.url().includes('reader.invalid')) unexpected = true
    if (req.url().endsWith('/invoke') && req.postDataJSON()?.capability?.startsWith('sessions.')) unexpected = true
    if (req.url().endsWith('/library')) {
      const body = req.postDataJSON()
      calls.push(body.capability ?? body.action)
    }
  }
  page.on('request', observe)
  try {
    await nav('会话阅读器')
    const field = page.getByLabel('临时访问码')
    await field.waitFor()
    await capture('reader-locked')
    assert.deepEqual(calls, [])
    const grant = hub.json('reader', 'allow', '--minutes', '15', '--apply').result
    await field.fill(grant.access)
    await button('解锁阅读器').click()
    await button('锁定并清空').waitFor()
    await page.getByLabel('检索本机会话').fill(marker)
    await nav('插件管理')
    await nav('会话阅读器')
    await field.waitFor()
    assert.equal(await field.inputValue(), '')
    await field.fill(grant.access)
    await button('解锁阅读器').click()
    await button('锁定并清空').waitFor()
    assert.equal(await page.getByLabel('检索本机会话').inputValue(), '')
    assert(calls.length > 0 && calls.every((item) => item === 'status'))
    const scope = page.getByLabel('检索范围')
    const hit = page.locator('.reader-hit').filter({ hasText: title })
    const dialog = page.getByRole('article', { name: '会话正文' })
    await page.getByLabel('检索本机会话').fill(marker)
    await button('检索').click()
    await hit.waitFor()
    assert.equal(calls.includes('sessions.read'), false)
    await hit.click()
    await dialog.getByText('用户', { exact: true }).first().waitFor()
    assert.equal(await dialog.locator('li.user p').first().textContent(), first)
    assert.equal(await dialog.locator('img,script,a,iframe,object').count(), 0)
    await capture('reader')
    await page.setViewportSize({ width: 360, height: 800 })
    await capture('mobile-reader')
    assert(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth + 1))
    await button('下一页消息', dialog).click()
    await dialog.getByText('合成对话第 21 条').waitFor()
    await button('上一页消息', dialog).click()
    await dialog.getByText('合成对话第 3 条').waitFor()
    await page.setViewportSize({ width: 1366, height: 900 })
    const pending = page.waitForEvent('download')
    await button('导出 JSON', dialog).click()
    const file = await pending
    const buffer = readFileSync(await file.path())
    assert.equal(JSON.parse(buffer).bundle.session.messages.length, 23)
    await button('归档', dialog).click()
    await button('取消', modal).click()
    assert.equal(calls.includes('confirm'), false)
    await button('归档', dialog).click()
    await button('确认归档', modal).click()
    await page.getByText(/阅读器已更新/).waitFor()
    await scope.selectOption('archived')
    await button('检索').click()
    await hit.getByText('已归档').waitFor()

    await button('导入文本包').click()
    await modal.locator('input[type=file]').setInputFiles({ name: 'example.json', mimeType: 'application/json', buffer })
    await button('预览导入', modal).click()
    await button('确认导入副本', modal).click()
    await page.getByText(/阅读器已更新/).waitFor()
    await scope.selectOption('imported')
    await button('检索').click()
    await hit.click()
    await button('隐藏副本', dialog).click()
    await button('确认隐藏副本', modal).click()
    await page.getByText(/阅读器已更新/).waitFor()
    await button('清理预览').click()
    await modal.getByText('其中可清理的隐藏副本').waitFor()
    assert.match(await modal.locator('dd').last().textContent(), /^1 个文件/)
    await capture('reader-storage')
    await button('关闭', modal).last().click()
    await scope.selectOption('hidden')
    await button('检索').click()
    await hit.click()
    await button('恢复显示', dialog).click()
    await button('确认恢复显示', modal).click()
    await page.getByText(/阅读器已更新/).waitFor()
    await scope.selectOption('imported')
    await button('检索').click()
    await hit.click()
    await dialog.waitFor()
    assert.equal(readFileSync(log, 'utf8'), original)
    assert(await page.evaluate((secrets) =>
      secrets.every((s) => ![location.href, JSON.stringify(sessionStorage), JSON.stringify(localStorage)]
        .some((text) => text.includes(s))), [grant.access, marker, title]))
    hub.json('reader', 'revoke', '--apply')
    await field.waitFor({ timeout: 12_000 })
    assert.equal(await field.inputValue(), '')
    assert.equal(await dialog.count(), 0)
    assert.equal(await page.getByText(title, { exact: true }).count(), 0)
    assert.equal(unexpected, false)
  } finally {
    page.off('request', observe)
  }
}
