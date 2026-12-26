import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'

// Isolate the retention fixture from the current-day reports. It must be
// written before the existing backup and recovery exercise in verifyLocal.
const from = Date.UTC(2024, 1, 28) / 1000
export function seedRetention(hub) {
  const rows = [
    { timestamp: from, type: 'session_meta', payload: { id: 'retention' } },
    { timestamp: from, type: 'turn_context', payload: { model: 'sample-model', service_tier: 'priority' } },
    ...[1, 2, 3].map((i) => ({
      type: 'event_msg',
      timestamp: from + i,
      payload: { type: 'token_count', info: { last_token_usage: { input_tokens: 20, output_tokens: 8 } } },
    })),
  ]
  writeFileSync(
    join(hub.sessions, 'rollout-retention.jsonl'),
    rows.map((row) => JSON.stringify(row)).join('\n') + '\n',
  )
  hub.json('invoke', 'telemetry.sync', '--app', 'codex', '--input', '{"quota":false}', '--apply')
}

export async function verifyRetention({ page, hub, modal, delivery, capture, verifyMobileTables, button }) {
  const filter = { node: hub.id, app: 'codex', channel: 'sessions', from, to: from + 86400 }
  const read = (name) => hub.json('invoke', name, '--input', JSON.stringify(filter)).result
  function totals() {
    const { groups, ...count } = read('telemetry.summary')
    return count
  }
  const quota = () => {
    const { has_more, observations } = hub.json('invoke', 'telemetry.quota').result
    assert.equal(has_more, false)
    return observations
  }
  const history = () => read('telemetry.history').records
  const samples = quota()
  assert(samples.length > 0)
  const original = totals()
  assert.equal(original.requests, 3)
  assert.equal(history().length, 3)
  await delivery.getByRole('button', { name: /查看投递与来源/ }).click()

  for (const mode of ['compact', 'purge']) {
    const before = history()
    await button('压缩或清理账本', delivery).click()
    await modal.getByLabel('处理方式').selectOption(mode)
    await modal.getByLabel('渠道').selectOption('sessions')
    await modal.getByLabel('来源节点 ID').fill(hub.id)
    await modal.getByLabel('来源应用 ID').fill('codex')
    await modal.getByLabel('UTC 起始日').fill('2024-02-28')
    await modal.getByLabel(/UTC 截止日/).fill('2024-02-29')
    const [response] = await Promise.all([
      page.waitForResponse(
        (r) =>
          r.url().endsWith('/api/v1/invoke') &&
          r.request().postDataJSON().capability === 'telemetry.maintain',
      ),
      button('预览影响', modal).click(),
    ])
    const { status, result, operation_id } = await response.json()
    assert.equal(status, 'preview')
    assert.equal(result.safe, true, result.reason)
    assert.equal(result.verified, false)
    assert.deepEqual(result.before, totals())
    assert.deepEqual(history(), before)
    const apply = button(mode === 'compact' ? '确认压缩' : '确认清理', modal)
    assert(await apply.isDisabled())
    await capture('retention-' + mode)
    await page.setViewportSize({ width: 360, height: 800 })
    await verifyMobileTables()
    assert(
      await modal
        .locator('.table-scroll')
        .evaluate((el) => el.clientHeight > 0 && el.scrollHeight <= el.clientHeight + 1),
      'The full impact table must be visible in the review scroll area',
    )
    await capture('mobile-retention-' + mode)
    await modal.getByText('合计（美元）', { exact: true }).scrollIntoViewIfNeeded()
    await capture('mobile-retention-totals-' + mode)
    await modal.getByRole('checkbox').check()
    const [confirmation] = await Promise.all([
      page.waitForResponse(
        (r) =>
          r.url().endsWith('/api/v1/confirm') && r.request().postDataJSON().operation_id === operation_id,
      ),
      apply.click(),
    ])
    const receipt = await confirmation.json()
    assert.equal(receipt.status, 'ok')
    assert.deepEqual(receipt.result, { ...result, verified: true })
    await modal.getByText(/账本回读校验通过/).waitFor()
    assert.deepEqual(receipt.result.after, totals())
    assert.deepEqual(quota(), samples)
    if (mode === 'compact') {
      assert.deepEqual(totals(), original)
      assert.equal(history().length, 1)
      assert.equal(history()[0].end, filter.to)
    } else {
      assert.equal(totals().requests, 0)
      assert.deepEqual(history(), [])
    }
    await button('关闭窗口', modal).click()
    await page.setViewportSize({ width: 1366, height: 900 })
  }
  await delivery.getByRole('button', { name: /收起/ }).click()
}
