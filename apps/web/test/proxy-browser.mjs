import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'

// A separate local listener proves switching a route never sends a probe or
// a model request, even when an active profile is visible in the browser.
export async function verifyProxy({
  page,
  hub,
  nav,
  button,
  modal,
  field,
  preview,
  confirm,
  capture,
  verifyMobileTables,
}) {
  let requests = 0
  const upstream = createServer((_, res) => {
    requests++
    res.writeHead(503).end()
  })
  upstream.listen(0, '127.0.0.1')
  await once(upstream, 'listening')
  try {
    const status = (app) => hub.json('invoke', 'proxy.status', '--app', app).result
    assert.equal(status('codex').enabled, false)
    await nav('账号与供应商')
    await button('添加账号').click()
    await field('name').fill('代理测试账号')
    await field('app').selectOption('codex')
    await field('kind').selectOption('api_key')
    await field('custody').selectOption('local')
    const dummy = 'isolated-proxy-fixture-key'
    await field('api_key').fill(dummy)
    await preview()
    assert(!(await modal.innerHTML()).includes(dummy))
    await confirm()
    await page.getByText('代理测试账号', { exact: true }).first().waitFor()
    const account = hub.json('invoke', 'account.list').result.accounts.find((a) => a.name === '代理测试账号')
    await button('添加供应商').click()
    await field('name').fill('回环兼容服务')
    await field('app').selectOption('codex')
    await field('account_id').selectOption(account.id)
    assert.equal(await field('protocol').locator('option[value=gemini]').count(), 0)
    assert.equal(await field('protocol').locator('option[value=anthropic]').count(), 1)
    await field('protocol').selectOption('chat')
    await field('model').fill('isolated-chat-model')
    await field('base_url').fill('http://127.0.0.1:' + upstream.address().port + '/v1')
    await preview()
    await confirm()
    const row = page.getByRole('row').filter({ hasText: '回环兼容服务' })
    await row.getByText('仅本机代理', { exact: true }).waitFor()
    assert.equal(await button('启用', row).count(), 0)
    const provider = hub
      .json('invoke', 'provider.list')
      .result.providers.find((p) => p.name === '回环兼容服务')
    await button('本机代理').click()
    const panel = page.getByRole('region', { name: 'Codex 本机代理' })
    await panel.getByLabel('Codex 代理供应商').selectOption(provider.id)
    await button('预览启用', panel).click()
    await preview()
    await modal.getByText('gateway', { exact: true }).first().waitFor()
    assert((await modal.locator('dl.result dd').first().innerText()).includes('完整请求'))
    assert(!(await modal.innerHTML()).includes(dummy))
    assert.equal(status('codex').enabled, false)
    await capture('proxy-preview')
    await confirm()
    const active = status('codex')
    assert(active.enabled && active.ready)
    assert.equal(active.route.provider_id, provider.id)
    assert.equal(active.route.adapter.id, 'gateway')
    assert.equal(status('agy').enabled, false)
    await panel.getByText('agentdrome proxy exec codex -- <兼容命令>', { exact: true }).waitFor()
    assert(!(await panel.innerHTML()).includes(dummy))
    await capture('proxy')
    await page.setViewportSize({ width: 360, height: 800 })
    await verifyMobileTables()
    await capture('mobile-proxy')
    await button('预览停用', panel).click()
    await preview()
    assert.equal(status('codex').ready, true)
    await confirm()
    await panel.getByText('已停用', { exact: true }).waitFor()
    assert.equal(status('codex').route, null)
    assert.equal(requests, 0)
    await page.setViewportSize({ width: 1366, height: 900 })
  } finally {
    upstream.closeAllConnections()
    upstream.close()
  }
}
