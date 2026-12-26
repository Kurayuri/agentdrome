import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { verifyFilters } from './filter-browser.mjs'

// The same synthetic client later sends through the hub. Local receipts must
// remain independently queryable on the sending node, even after disabling it.
export async function verifyNodeLedger({
  browser, page, hub, node, button, modal, capture, verifyMobileTables, waitFor, port,
}) {
  const history = (host) => host.json('invoke', 'telemetry.history', '--input', '{"channel":"gateway"}').result.records
  const account = node.apply('account.save', {
    name: 'Node fixture', app: 'agy', kind: 'api_key', custody: 'local', api_key: 'local-ledger-test-key',
  })
  const route = node.apply('provider.save', {
    name: 'Node loopback', app: 'agy', account_id: account.id, protocol: 'gemini',
    model: 'sample-model', base_url: 'http://127.0.0.1:' + port,
  })
  node.json('proxy', 'enable', 'agy', '--provider', route.id, '--apply')
  await node.sendSample(true)
  await waitFor(() => history(node).length === 1, 'No local gateway measurement')
  node.json('proxy', 'disable', 'agy', '--apply')
  const [receipt] = history(node)
  assert.equal(receipt.metadata_v2.source_ref, 'proxy:local')
  assert.equal(receipt.cost_kind, 'unknown')
  assert.equal(history(hub).length, 0)

  await button('网关实测').click()
  await page.getByText('64 / 16', { exact: true }).first().waitFor()
  await page.getByText(/补价需在该设备的本地控制台操作/).waitFor()
  assert.equal(await button('补齐本页费用').count(), 0)
  await button('计量明细').click()
  await modal.getByText('proxy:local', { exact: true }).waitFor()
  await button('关闭', modal).click()
  await button('核账与排除原因').click()
  await modal.getByText(/缺少可靠标识的会话/).waitFor()
  assert.equal(await button('旧账排除原因', modal).count(), 0)
  await button('关闭', modal).click()
  await page.setViewportSize({ width: 360, height: 780 })
  await verifyMobileTables()
  await capture('mobile-node-gateway')
  await page.setViewportSize({ width: 1366, height: 900 })
  await button('本地会话与导入').click()
  await page.getByText('128 / 24', { exact: true }).first().waitFor()

  const sessions = () => node.json('invoke', 'telemetry.history').result.records
  const original = sessions()
  node.apply('pricing.save', { model: 'sample-model', tier: 'priority', input: '2', output: '4', cache_read: '1' })
  const link = node.command('ui')
  const endpoint = new URL(link)
  assert.equal(endpoint.hostname, '127.0.0.1')
  const local = await browser.newPage({ locale: 'zh-CN', serviceWorkers: 'block' })
  local.setDefaultTimeout(6000)
  await local.route('**/*', (r) => new URL(r.request().url()).origin === endpoint.origin ? r.continue() : r.abort())
  const dialog = local.getByRole('dialog')
  try {
    await local.goto(link)
    await local.getByRole('navigation').getByRole('link', { name: '用量与配额' }).click()
    await button('网关实测', local).click()
    await button('补齐本页费用', local).click()
    await button('预览操作', dialog).click()
    await dialog.getByText('0.000224', { exact: true }).first().waitFor()
    assert.deepEqual(history(node), [receipt])
    await button('确认执行', dialog).click()
    await dialog.getByText('操作已完成').waitFor()
    await button('关闭窗口', dialog).click()
    await local.getByText('$0.000224', { exact: true }).first().waitFor()
    assert.equal(history(node)[0].cost_usd, '0.000224')
    assert.deepEqual(sessions(), original)
    assert.equal(history(hub).length, 0)
  } finally {
    await local.close()
  }
}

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
