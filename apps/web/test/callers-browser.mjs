import assert from 'node:assert/strict'

// Disposable local catalog only. Never start a lease or contact a model.
export async function verifyCallers({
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
  await nav('账号与供应商')
  await button('添加账号').click()
  await field('name').fill('代理测试账号')
  await field('app').selectOption('codex')
  await field('kind').selectOption('api_key')
  await field('custody').selectOption('local')
  await field('api_key').fill('synthetic-local-placeholder')
  await preview()
  await confirm()
  const account = hub.json('invoke', 'account.list').result.accounts.find((a) => a.name === '代理测试账号')
  await button('添加供应商').click()
  await field('name').fill('本机代理样本')
  await field('app').selectOption('codex')
  await field('account_id').selectOption(account.id)
  await field('protocol').selectOption('responses')
  await field('model').fill('sample-model')
  await field('base_url').fill('https://example.invalid/v1')
  await preview()
  await confirm()
  const p = hub.json('invoke', 'provider.list').result.providers.find((p) => p.name === '本机代理样本')
  const panel = page.getByRole('region', { name: '本机代理调用方' })
  const calls = []
  const watch = (req) => {
    if (!req.url().endsWith('/invoke')) return
    const cap = req.postDataJSON().capability
    if (cap.startsWith('caller.')) calls.push(cap)
  }
  page.on('request', watch)
  await button('查看调用方', panel).click()
  await panel.getByLabel('代理应用').selectOption('agy')
  await button('新建调用方', panel).click()
  await modal.getByText(/请先为 Antigravity 添加本机 API 供应商/).waitFor()
  assert.equal(await modal.getByRole('checkbox').count(), 0)
  await button('取消', modal).click()
  await panel.getByLabel('代理应用').selectOption('codex')
  const users = () => hub.json('invoke', 'caller.list', '--app', 'codex').result.callers
  await button('新建调用方', panel).click()
  await field('caller').fill('web-build')
  await modal.getByRole('checkbox', { name: /本机代理样本/ }).check()
  await button('填入所选供应商的模型', modal).click()
  assert.equal(await field('models').inputValue(), 'sample-model')
  await field('concurrency').fill('2')
  await field('daily_budget').fill('12')
  await capture('caller-form')
  await page.setViewportSize({ width: 360, height: 800 })
  await capture('mobile-caller-form')
  await preview()
  await modal.getByText('12 次尝试', { exact: true }).waitFor()
  await capture('mobile-caller-preview')
  assert.deepEqual(users(), [])
  await confirm()
  await panel.getByText('v1 · 已授权', { exact: true }).waitFor()
  assert.deepEqual(users()[0].providers, [{ id: p.id, revision: p.revision }])
  assert.equal(users()[0].daily_budget, 12)
  await verifyMobileTables()
  await capture('mobile-callers')
  await page.setViewportSize({ width: 1366, height: 900 })
  await button('编辑', panel).click()
  assert(await field('caller').evaluate((el) => el.readOnly))
  await field('daily_budget').fill('5')
  await preview()
  await modal.getByText('5 次尝试', { exact: true }).waitFor()
  assert.equal(users()[0].daily_budget, 12)
  await confirm()
  await panel.getByText('剩余 5 次', { exact: true }).waitFor()
  assert.equal(users()[0].revision, 2)
  const edit = {
    id: p.id,
    name: '代理样本新版',
    app: p.app,
    account_id: account.id,
    protocol: p.protocol,
    model: p.model,
    base_url: p.base_url,
  }
  hub.json('invoke', 'provider.save', '--input', JSON.stringify(edit), '--apply')
  await button('刷新').click()
  await panel.getByText(/版本不可用/).waitFor()
  await button('编辑', panel).click()
  await button('移除旧版本', modal).click()
  const replacement = modal.getByRole('checkbox', { name: /代理样本新版/ })
  assert(!(await replacement.isChecked()))
  await replacement.check()
  await preview()
  await confirm()
  assert.deepEqual(users()[0].providers, [{ id: p.id, revision: p.revision + 1 }])
  await button('路由记录', panel).click()
  await panel.getByText('暂无路由记录').waitFor()
  await button('撤销', panel).click()
  await preview()
  assert.equal(users()[0].enabled, true)
  await capture('caller-revoke')
  await confirm()
  await panel.getByText('v4 · 已撤销', { exact: true }).waitFor()
  await capture('callers')
  assert.equal(users()[0].enabled, false)
  assert.deepEqual(new Set(calls), new Set(['caller.list', 'caller.save', 'caller.revoke', 'caller.audit']))
  page.off('request', watch)
}
