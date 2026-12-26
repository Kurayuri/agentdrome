import assert from 'node:assert/strict'

// Only the CLI on the disposable hub exchanges account metadata. The browser
// can copy instructions and reauthorize individual entries through account.save.
export async function verifyAccountTransfer({
  page, hub, candidate, nav, button, modal, field, preview, confirm, capture, verifyMobileTables,
}) {
  const forbidden = []
  const watch = (req) => {
    if (!req.url().endsWith('/invoke')) return
    const { capability } = req.postDataJSON()
    if (['plugin.replace', 'account.snapshot', 'account.restore'].includes(capability))
      forbidden.push(capability)
  }
  page.on('request', watch)
  const accounts = () => hub.json('invoke', 'account.list').result.accounts
  const initial = accounts().find((a) => a.name === '开发账号')
  assert(initial?.status === 'ready' && initial.nodes.length === 1)
  const current = () => accounts().find((a) => a.id === initial.id)
  const guide = page.getByRole('region', { name: '账号库迁移' })
  await nav('插件管理')
  await guide.locator('summary').click()
  const install = './agentdrome plugin install ./agentdrome-accounts-reauth --trust --allow provider.references'
  await guide.getByText(install, { exact: true }).waitFor()
  assert.equal(await guide.locator('input').count(), 0)
  hub.json('plugin', 'install', candidate, '--trust', '--allow', 'provider.references')
  await button('刷新').click()
  const replace = (from, to) => ['plugin', 'replace', from, to, '--group', 'accounts']
  const command = (from, to) =>
    guide.getByText('./agentdrome ' + replace(from, to).join(' '), { exact: true })
  for (const reverse of [false, true]) {
    const [from, to] = reverse ? ['accounts-reauth', 'accounts'] : ['accounts', 'accounts-reauth']
    await command(from, to).waitFor()
    assert.equal(await button('解绑', page.getByRole('row').filter({ hasText: 'account.list' })).count(), 0)
    const plan = hub.json(...replace(from, to))
    assert(plan.reauthorization_required)
    assert.equal(plan.overwrite_required, reverse)
    const flags = reverse ? ['--overwrite'] : []
    hub.json(...replace(from, to), '--expect', plan.plan_sha256, '--reauthorize', '--apply', ...flags)
    assert.equal(current().status, 'unavailable')
    assert.deepEqual(current().nodes, initial.nodes)
    await button('刷新').click()
    await command(to, from).waitFor()
    if (reverse) break
    await page.setViewportSize({ width: 360, height: 800 })
    await verifyMobileTables()
    await capture('mobile-account-transfer')
    await page.setViewportSize({ width: 1366, height: 900 })
    await nav('账号与供应商')
    const row = page.getByRole('row').filter({ has: button('补录密钥') }).filter({ hasText: initial.id })
    await button('补录密钥', row).click()
    assert.equal(await field('id').inputValue(), initial.id)
    for (const key of ['nodes', 'group', 'tags', 'if_revision']) assert.equal(await field(key).count(), 0)
    assert.equal(await field('api_key').inputValue(), '')
    assert.equal(await field('api_key').getAttribute('type'), 'password')
    const dummy = 'synthetic-reauthorization-only'
    await field('api_key').fill(dummy)
    await preview()
    assert(!(await modal.innerHTML()).includes(dummy))
    assert.equal(current().status, 'unavailable')
    await confirm()
    assert.equal(current().status, 'ready')
    assert.deepEqual(current().nodes, initial.nodes)
    await button('查看调用方').click()
    await page.getByRole('region', { name: '本机代理调用方' }).getByText('web-build').waitFor()
    await nav('插件管理')
  }
  page.off('request', watch)
  assert.deepEqual(forbidden, [])
}
