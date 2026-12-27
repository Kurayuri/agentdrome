import assert from 'node:assert/strict'
import { button } from '../identity-fixture.mjs'
import { management, review } from '../pairing-fixture.mjs'
import { registry, switchPane } from '../plugins-fixture.mjs'
import { usageFile } from './refresh.mjs'

async function collection(ctx) {
  const { page, host, evidence } = ctx
  const panel = management(page)
  const before = registry(host)
  usageFile(host, 'w16-coverage', new Date().toISOString(), 11, 'w16-coverage')
  await switchPane(page, '能力绑定')
  await panel.getByLabel('能力', { exact: true }).selectOption('usage.collect')
  await panel.getByText('整应用绑定会影响该应用的全部实例。').waitFor()
  assert.equal(await panel.getByLabel('实例标识').count(), 0)
  await panel.getByLabel('实现', { exact: true }).selectOption('usage')
  await button(panel, '预演绑定').click()
  const draft = page.getByRole('dialog', { name: '核对管理操作' })
  const count = draft.getByText('来源记录数', { exact: true }).locator('..').locator('dd')
  assert(Number(await count.innerText()) > 0)
  await review(page, { expected: ['usage.collect', 'Codex', 'usage'] })
  const after = registry(host)
  const active = after.bindings.filter(row => row.capability === 'usage.collect' && row.app === 'codex')
  assert.equal(active.length, 1)
  assert.equal(active[0].instance, 'default')
  assert.equal(active[0].plugin, 'usage')
  assert.deepEqual(after.grants, before.grants)
  evidence('C09', '用量采集器经覆盖检查后按应用绑定', '合成来源记录数大于零，Codex 全应用绑定 usage，回读有效且授权未扩大')
}

export async function suites(ctx) {
  const { page, host, evidence } = ctx
  await collection(ctx)
  const before = registry(host)
  const region = id => management(page).getByRole('region', { name: '套件 ' + id, exact: true })
  async function change(id, action) {
    const control = button(region(id), action)
    await control.click().catch(async failure => {
      const panel = management(page)
      const flags = {
        region: await region(id).count(), pressed: await button(panel, '套件').getAttribute('aria-pressed', { timeout: 500 }).catch(() => undefined),
        control: await control.count(), alert: await panel.getByRole('alert').count(),
      }
      throw new Error(action + ' unavailable ' + JSON.stringify(flags), { cause: failure })
    })
    await review(page, { expected: [id === 'codex' ? 'Codex' : 'Antigravity'] })
    const after = registry(host)
    assert.equal(!!after.suites.installed[id], action !== '卸载套件')
    assert.deepEqual(after.bindings, before.bindings)
    assert.deepEqual(after.grants, before.grants)
    assert(!after.disabled.includes('accounts'))
  }
  await switchPane(page, '套件')
  const codex = region('codex')
  await codex.getByRole('checkbox', { name: 'models', exact: true }).check()
  await change('codex', '安装套件')
  assert(registry(host).suites.installed.codex.options.includes('models'))
  await change('agy', '安装套件')
  await codex.getByText('查看依赖与版本', { exact: true }).click()
  const details = codex.locator('details.suite')
  await details.getByText(/进程协议 v1/).waitFor()
  const usage = details.getByRole('row').filter({ hasText: 'usage.collect' }).filter({ hasText: '必需' })
  await usage.getByText('显式绑定', { exact: true }).waitFor()
  const account = details.getByRole('row').filter({ hasText: 'account.list · v1' })
  await account.getByText(/引用套件.*agy.*codex/).waitFor()
  await account.getByText(/依赖.*provider.references/).waitFor()
  await account.getByText(/接口兼容 · v/).waitFor()
  await codex.getByText('查看依赖与版本', { exact: true }).click()
  evidence('C06', '显示套件版本、推荐依赖、共享关系及显式选择', '可核对进程协议、账号依赖、两个套件的共享引用和显式用量绑定')
  await change('codex', '更新套件')
  await change('codex', '卸载套件')
  assert(registry(host).suites.installed.agy)
  evidence('C07', '安装可选组件、更新后再移除套件', 'models 已登记，移除 Codex 后 Antigravity 与共享账号库仍在，原绑定和授权完全保留')
}
