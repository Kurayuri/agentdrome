// C10. The existing Web session drives all six cutovers on the enrolled target.
// After the reverse account transfer, pin the original synthetic route again.
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, symlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, review } from '../pairing-fixture.mjs'
import { open, registry } from '../plugins-fixture.mjs'
import { accounts, checkHistory, install, reenter, switchStore, transferDefinition } from '../handoff-fixture.mjs'
import { reconfirm } from './development.mjs'
import { observe, priceBook } from './handoff-state.mjs'

export const grants = [
  'plugins.read', 'plugins.upload', 'plugins.execute', 'plugins.install', 'plugins.authorize', 'plugins.lifecycle',
  'handoff.read', 'handoff.accounts', 'handoff.managed', 'handoff.providers', 'handoff.pricing',
  'handoff.telemetry', 'handoff.sync', 'handoff.pending', 'handoff.reauthorize',
  'handoff.definitions.read', 'handoff.definitions.write',
  'pricing.read', 'pricing.edit',
]

// Keep the simulated service's PATH closed. The upstream example executable
// uses /usr/bin/env python3. Supply only that interpreter, no shell utilities.
export function installation(ctx) {
  const bin = mkdtempSync(join(tmpdir(), 'agentdrome-ledger-runtime-'))
  ctx.cleanup(() => rmSync(bin, { recursive: true, force: true }))
  symlinkSync('/usr/bin/python3', join(bin, 'python3'))
  return { target: { env: { PATH: bin } } }
}

export async function run(ctx) {
  const { page, host, evidence, development } = ctx
  const { name, endpoint, credential } = development
  const sample = owner => accounts(host, owner).find(row => row.name === name + ' 凭据')
  const source = sample('accounts')
  assert(source && source.has_value && source.status === 'ready')
  assert.equal(accounts(host, 'accounts').filter(row => row.kind === 'api_key').length, 1)
  const transfer = async (family, from, to, count, displaced) => {
    await switchStore(page, family, from, to, { count, displaced, privateText: credential })
    assert(registry(host).disabled.includes(from))
    assert(!registry(host).disabled.includes(to))
  }
  const pair = async (family, original, candidate) => {
    const prior = observe(host, original)
    assert(prior.count > 0, family + ' must carry state through both transfers')
    await transfer(family, original, candidate, prior.count, 0)
    assert.deepEqual(observe(host, candidate), prior)
    assert.deepEqual(observe(host, original), prior)
    await transfer(family, candidate, original, prior.count, prior.count)
    assert.deepEqual(observe(host, original), prior)
    return prior.count
  }

  console.log('C10 · 核对价格、账本、队列的整组切换与回读')
  await open(page, '已登记插件')
  const pricing = management(page).getByRole('article', { name: '插件 pricing', exact: true })
  await button(pricing, '停用插件').click()
  await review(page, { expected: ['pricing'] })
  await priceBook(page, host, transfer)
  evidence('C10', '回切必须携带替代实现活动期间新增的费率。',
    '初始 1 条，替代库独立新增 1 条，原库仍为 1 条。回切后逐值核对两条费率，再通过页面撤销两条测试覆盖。')
  await install(page, 'alternate-telemetry')
  const entries = await pair('telemetry', 'telemetry', 'alternate-telemetry')
  await install(page, 'sync-alt', ['telemetry.compare', 'telemetry.ingest', 'quota.collect', 'quota.query'])
  const queue = await pair('sync', 'sync', 'sync-alt')

  console.log('C10 · 核对 v1 启动定义和非空供应商目录')
  const managed = await transferDefinition(page, host)
  await install(page, 'providers-alt', ['account.import', 'account.resolve'])
  const providers = await pair('providers', 'providers', 'providers-alt')
  evidence('C10', '核对来源及目标原有记录总数、计划摘要和双向回执，独立比对存储内容。',
    `账本 ${entries} 条、队列状态 ${queue} 条（含游标或序号）、供应商库 ${providers} 条，双向内容摘要一致。启动定义库 ${managed} 条，回切后复核同一实例。`)

  console.log('C10 · 切换账号库，分别确认两次重新授权')
  await install(page, 'accounts-reauth', ['provider.references'])
  const vault = observe(host, 'accounts').count
  for (const [from, to] of [['accounts', 'accounts-reauth'], ['accounts-reauth', 'accounts']]) {
    const prior = sample(from)
    assert(prior && prior.has_value)
    await transfer('accounts', from, to, vault, to === 'accounts' ? vault : 0)
    assert.equal(observe(host, to).count, vault)
    assert.deepEqual(sample(from), prior)
    const inactive = sample(to)
    assert.equal(inactive.id, source.id)
    assert.equal(inactive.revision, prior.revision)
    assert.equal(inactive.status, 'unavailable')
    assert.equal(inactive.has_value, 0)
    await reenter(page, name, credential, { endpoint })
    const active = sample(to)
    assert.equal(active.revision, prior.revision + 1)
    assert.equal(active.status, 'ready')
    assert.equal(active.has_value, 1)
  }
  await closeManagement(page)
  await reconfirm(ctx)
  assert.equal(sample('accounts').revision, source.revision + 2)
  checkHistory(host, [credential])
  evidence('C10', '六组整组交接并带当前状态回切，账号需逐次重新授权',
    '六组均回读原实现，受管定义一致，原账号 ID 保留且修订增加两次，代理按新修订重新核准')
}
