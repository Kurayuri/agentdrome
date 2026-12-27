import assert from 'node:assert/strict'
import { unlinkSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

// Only the synthetic AGY CLI in this temporary hub reads this marker.
export async function verifyLocalLogin({ page, hub, nav, modal, button, capture, checkpoint }) {
  checkpoint('Review local and managed login separately and recheck an expired synthetic login')
  const marker = join(dirname(hub.state), 'fixture-signed-out')
  const calls = []
  function observe(request) {
    if (request.url().endsWith('/api/v1/invoke')) calls.push(request.postDataJSON())
  }
  page.on('request', observe)
  const agy = page.locator('.login-list > div').filter({ hasText: 'Antigravity' })
  const checks = () => calls.filter((c) => c.capability === 'account.verify')
  const review = async (name, row, input) => {
    const before = checks().length
    await button(name, row).click()
    await modal.getByText(/AGY 可能共享系统钥匙串/).waitFor()
    assert.equal(checks().length, before)
    await button('开始核实', modal).click()
    await modal.getByText(/本机核实时间/).waitFor()
    assert.equal(checks().length, before + 1)
    assert.deepEqual(checks().at(-1), {
      node: hub.id, app: 'agy', instance: 'default', capability: 'account.verify',
      expected_plugin: 'antigravity', input,
    })
    assert.equal(await modal.getByText('已验证', { exact: true }).count(), 0)
  }
  await review('核实本机登录', agy, {})
  await modal.getByText('已登录', { exact: true }).waitFor()
  await button('关闭窗口', modal).click()
  const account = hub.apply('account.save', {
    name: '独立登录演练', app: 'agy', kind: 'native', custody: 'local',
  })
  await button('刷新').click()
  const managed = page.getByRole('row').filter({ hasText: account.id })
  await review('核实受管登录', managed, { account_id: account.id, account_revision: account.revision })
  await modal.getByText(/受管 CLI 账号/).waitFor()
  await button('关闭窗口', modal).click()
  hub.apply('account.remove', { id: account.id })
  writeFileSync(marker, '', { flag: 'wx' })
  await nav('用量与配额')
  const group = page.getByRole('region', { name: 'Antigravity 配额目标' })
  const current = group.getByRole('row').filter({ hasText: '当前原生登录' })
  await current.getByText('授权过期', { exact: true }).waitFor()
  assert.equal(await button('默认登录指引', current).count(), 1)
  await review('复核本机登录', current, {})
  await modal.getByText('未登录', { exact: true }).waitFor()
  await button('登录指引', modal).waitFor()
  unlinkSync(marker)
  const ready = page.waitForResponse(async (response) => {
    if (!response.url().endsWith('/api/v1/invoke') || !response.ok()) return false
    const body = response.request().postDataJSON()
    if (body.capability !== 'quota.targets' || body.app !== 'agy') return false
    return (await response.json()).result.targets.some((t) => t.id === 'native:current' && t.status === 'ready')
  })
  await button('我已重新登录，再次核实', modal).click()
  await ready
  await modal.getByText('已登录', { exact: true }).waitFor()
  await modal.getByText(/不能证明上游授权已恢复/).waitFor()
  assert.equal(checks().length, 4)
  assert.deepEqual(checks().at(-1), checks().at(-2))
  await capture('login-recheck')
  await button('关闭窗口', modal).click()
  await current.getByText('就绪', { exact: true }).waitFor()
  assert.equal(await button('复核本机登录', current).count(), 0)
  assert(!calls.some((c) => [
    'account.login', 'quota.native', 'quota.query', 'quota.collect', 'telemetry.quota_refresh', 'telemetry.sync',
  ].includes(c.capability)))
  page.off('request', observe)
  await nav('账号与供应商')
}
