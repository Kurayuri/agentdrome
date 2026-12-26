import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { verifyFilters } from './filter-browser.mjs'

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
  hasWeighted,
  hasFilters,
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
    async function addChat(name, suffix) {
      await button('添加供应商').click()
      await field('name').fill(name)
      await field('app').selectOption('codex')
      await field('account_id').selectOption(account.id)
      assert.equal(await field('protocol').locator('option[value=gemini]').count(), 0)
      assert.equal(await field('protocol').locator('option[value=anthropic]').count(), 1)
      await field('protocol').selectOption('chat')
      await field('model').fill('isolated-chat-model')
      await field('base_url').fill('http://127.0.0.1:' + upstream.address().port + suffix + '/v1')
      await preview()
      await confirm()
    }
    await addChat('回环兼容服务', '')
    const row = page.getByRole('row').filter({ hasText: '回环兼容服务' })
    await row.getByText('仅本机代理', { exact: true }).waitFor()
    assert.equal(await button('启用', row).count(), 0)
    const provider = hub
      .json('invoke', 'provider.list')
      .result.providers.find((p) => p.name === '回环兼容服务')
    const routing = Array.isArray(status('codex').candidates)
    if (routing) await addChat('回环备选', '/backup')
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
    if (routing) {
      const alternate = hub
        .json('invoke', 'provider.list')
        .result.providers.find((p) => p.name === '回环备选')
      await button('添加备选', panel).click()
      await panel.getByRole('combobox', { name: 'Codex 备选 1', exact: true }).selectOption(alternate.id)
      await panel.getByLabel('Codex 备选 1 权重').fill('7')
      assert(await panel.getByLabel('允许安全重试').isDisabled())
      await button('离线比较策略', panel).click()
      await panel.getByText('固定供应商 · 回环兼容服务', { exact: true }).waitFor()
      await panel.getByText('权重、额度与会话粘性 · 回环备选', { exact: true }).waitFor()
      assert.equal(status('codex').route.routing, undefined)
      await capture('proxy-compare')
      await button('预览更新', panel).click()
      await preview()
      await modal.getByText('routing-fixed', { exact: true }).first().waitFor()
      assert(!(await modal.innerHTML()).includes(dummy))
      assert.equal(status('codex').route.routing, undefined)
      await confirm()
      const applied = status('codex').route.routing
      assert.equal(applied.selector.id, 'routing-fixed')
      assert.equal(applied.allow_retry, false)
      assert.equal(applied.alternatives[0].route.provider_id, alternate.id)
      assert.equal(applied.alternatives[0].weight, 7)
      await panel.getByText(/备选 1 · 回环备选 .*权重 7/).waitFor()
      assert(await button('预览更新', panel).isDisabled())
      await button('查看路由记录', panel).click()
      await panel.getByText('暂无路由记录').waitFor()
      assert(!(await panel.innerHTML()).includes(dummy))
      await capture('proxy-routing')
      if (hasWeighted) {
        await panel.getByText(/应用策略绑定 · routing-fixed/).click()
        await panel.getByRole('combobox', { name: 'Codex 路由策略' }).selectOption('routing-weighted')
        await button('预览切换策略', panel).click()
        await preview()
        assert.equal(status('codex').ready, true)
        await confirm()
        assert.equal(status('codex').ready, false)
        await panel.getByText(/应用策略绑定 · routing-weighted/).waitFor()
        await panel.getByLabel('允许安全重试').check()
        await button('预览更新', panel).click()
        await preview()
        await modal.getByText('routing-weighted', { exact: true }).first().waitFor()
        assert(!(await modal.innerHTML()).includes(dummy))
        assert.equal(status('codex').ready, false)
        await confirm()
        const updated = status('codex')
        assert.equal(updated.ready, true)
        assert.equal(updated.route.routing.selector.id, 'routing-weighted')
        assert.equal(updated.route.routing.allow_retry, true)
        assert.equal(updated.route.routing.alternatives[0].weight, 7)
        await panel.getByText('权重、额度与会话粘性 · 允许安全重试').waitFor()
        await capture('proxy-weighted')
      }
    }
    if (hasFilters)
      await verifyFilters({ page, panel, button, modal, status, preview, confirm, capture, dummy })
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
