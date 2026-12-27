// Verify the installation remains opt-in and the generic controls work without
// a provider-specific frontend or access to an actual identity.
import assert from 'node:assert/strict'
import { dirname, join } from 'node:path'

export async function verifyDelegation({ page, hub, exe, nav, quick, preview, confirm, field, capture }) {
  const app = 'delegation-demo'
  const executable = join(dirname(exe), 'agentdrome-' + app)
  const installed = hub.json('plugin', 'install', executable, '--trust')
  assert.equal(installed.enabled, false)
  hub.json('plugin', 'enable', app, '--apply')
  const current = () => hub.json('invoke', 'delegation.status', '--app', app).result
  const calls = []
  const inspect = (request) => {
    if (!request.url().endsWith('/api/v1/invoke')) return
    const body = request.postDataJSON()
    if (body.app === app) calls.push([body.capability, body.expected_plugin])
  }
  page.on('request', inspect)
  try {
    await page.reload()
    await nav('概览')
    await nav('短期委托演练')
    assert.equal(new URL(page.url()).hash, '#p/delegation-demo/demo')
    await page.reload()
    const issue = page.getByRole('button', { name: /delegation\.issue/ })
    await issue.waitFor()
    assert.deepEqual(calls, [], 'a navigation hint cannot invoke a capability')
    await capture('delegation-entry')
    await issue.click()
    assert.equal(await field('revision').inputValue(), '0')
    await field('scope').selectOption('demo.usage')
    await field('ttl_seconds').fill('240')
    await preview()
    assert.equal(current().state, 'absent')
    await capture('delegation-preview')
    await confirm()
    const active = current()
    assert.equal(active.grant.audience, hub.id)
    assert.equal(active.grant.scope, 'demo.usage')
    assert.equal(active.grant.expires_at - active.grant.issued_at, 240)

    await quick('演练 · 验证并试用')
    await field('revision').fill(String(active.revision))
    await field('scope').selectOption('demo.usage')
    await preview()
    await confirm()
    const audit = hub.json('invoke', 'delegation.audit', '--app', app).result
    assert.equal(audit.entries[0].decision, 'active')

    await quick('演练 · 撤销委托')
    await field('revision').fill(String(audit.revision))
    await preview()
    assert.equal(current().state, 'active')
    await confirm()
    assert.equal(current().revocation, 'confirmed')
    assert.deepEqual(calls, ['issue', 'exercise', 'revoke'].map((name) => ['delegation.' + name, app]))
  } finally {
    page.off('request', inspect)
    hub.json('plugin', 'disable', app, '--apply')
  }
  await page.reload()
  await page.getByText('该入口在当前节点不可用', { exact: true }).waitFor()
  assert.equal(await page.getByRole('link', { name: '短期委托演练' }).count(), 0)
  assert.equal(await page.getByRole('button', { name: /delegation\.issue/ }).count(), 0)
  await nav('概览')
}
