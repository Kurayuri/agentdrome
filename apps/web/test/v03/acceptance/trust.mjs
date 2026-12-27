// The three enrolling hosts are separate origins. The team never imports a
// pair file, edits a grant database, or copies an administrator's credential.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { button, loginAdmin } from '../identity-fixture.mjs'
import {
  closeManagement, issueInvitation, management, openPairing, pairConsoles, peerCard, review,
} from '../pairing-fixture.mjs'
import { state } from './evidence.mjs'

const peers = machine => state(machine, 'paired') ?? []
const granted = machine => state(machine, 'management.delegation.v1')?.scopes ?? []
const fingerprint = item => createHash('sha256').update(Buffer.from(item.identity.certificate, 'base64')).digest('hex')

async function rejectedInvitation(node, code, expired = false) {
  const { page } = node
  await openPairing(page)
  const panel = management(page)
  await panel.getByLabel('中心邀请码', { exact: true }).fill(code)
  const result = page.waitForResponse(response => {
    if (response.url() !== node.host.origin + '/api/v1/management') return false
    return response.request().postDataJSON().command?.action === 'pairing.join'
  })
  await button(panel, '核对中心身份').click()
  if ((await result).ok()) {
    assert(!expired, 'Expired invitation reached the approval step')
    await review(page, { privateText: code })
  }
  const warning = panel.locator('.management-body > [role=alert]')
  await warning.waitFor()
  if (expired) await warning.filter({ hasText: /过期/ }).waitFor()
  assert(!peers(node).length && !granted(node).length)
  assert(!(await panel.innerText()).includes(code))
  await button(panel, '重新核对').click()
  const cancel = button(panel, '取消邀请')
  await cancel.or(panel.getByLabel('中心邀请码', { exact: true })).first().waitFor()
  if (await cancel.isVisible()) {
    await cancel.click()
    await review(page)
  }
  await closeManagement(page)
}

async function invalidInvitations({ page, hub, other, evidence }, full) {
  const revoked = await issueInvitation(page)
  const panel = management(page)
  await button(panel, '取消邀请').click()
  await review(page, { privateText: revoked })
  const field = panel.getByLabel('一次性邀请码', { exact: true })
  await field.waitFor({ state: 'hidden' })
  await closeManagement(page)
  await rejectedInvitation(other, revoked)
  assert(!peers(hub).length)
  evidence('A08', '主动取消后旧邀请失效', '乙尝试已取消的邀请，两端仍无配对和委托', other)
  if (!full) return
  // Let a real three-minute invitation expire without changing the clock.
  console.log('W16 · waiting for invitation expiry')
  const expired = await issueInvitation(page)
  await field.waitFor({ state: 'hidden', timeout: 195_000 })
  await panel.getByText(/历史邀请/).click()
  await panel.getByText('已过期', { exact: true }).waitFor()
  await closeManagement(page)
  await rejectedInvitation(other, expired, true)
  assert(!peers(hub).length)
  evidence('A08', '真实超时后拒绝旧邀请', '中心历史显示已过期，乙在核准前得到过期提示，双方未建立信任', other)
}

async function remember(browser, hub, label) {
  const context = await browser.newContext({ locale: 'zh-CN', serviceWorkers: 'block' })
  const legacy = await context.newPage()
  legacy.setDefaultTimeout(10_000)
  // A legacy link is only used as the subject of a negative test.
  const { web } = JSON.parse(readFileSync(join(hub.host.state, 'endpoint.json'), 'utf8'))
  await legacy.goto(hub.host.origin + '/#token=' + web)
  await button(legacy, '登录与权限').waitFor()
  assert.equal(await button(legacy, '管理中心').count(), 0)
  await legacy.goto(hub.host.origin + '/#settings')
  await legacy.getByLabel('设备名称', { exact: true }).fill(label)
  await button(legacy, '记住此浏览器').click()
  await button(legacy.getByRole('dialog'), '确认执行').click()
  await legacy.getByText('已记住此浏览器', { exact: true }).waitFor()
  await legacy.reload()
  await legacy.getByText('已记住此浏览器', { exact: true }).waitFor()
  assert.equal(await button(legacy, '管理中心').count(), 0)
  return legacy
}

async function devices({ browser, hub, page }) {
  const first = await remember(browser, hub, 'Ordinary one')
  const second = await remember(browser, hub, 'Ordinary two')
  const row = (surface, label) => surface.getByRole('row').filter({ hasText: label })
  try {
    await row(second, 'Ordinary two').waitFor()
    assert.equal(await button(row(second, 'Ordinary one'), '撤销').count(), 0)
    await button(row(second, 'Ordinary two'), '撤销').click()
    await button(second.getByRole('dialog'), '确认执行').click()
    await button(second, '使用通行密钥登录').waitFor()
    await page.bringToFront()
    await page.goto(hub.host.origin + '/#settings')
    await button(row(page, 'Ordinary one'), '撤销').click()
    await button(page.getByRole('dialog'), '确认执行').click()
    await page.getByText('已撤销登录授权。').waitFor()
    await first.reload()
    await button(first, '使用通行密钥登录').waitFor()
    await page.goto(hub.host.origin)
  } finally {
    await Promise.all([first.context().close(), second.context().close()])
  }
}

export async function enroll(ctx, grants, otherGrants, full) {
  const { hub, target, other, standalone, page, evidence } = ctx
  const all = [hub, target, other, standalone]
  assert.deepEqual(all.map(machine => state(machine, 'identity').role), ['hub', 'node', 'node', 'standalone'])
  for (const machine of all) {
    assert.equal(state(machine, 'identity').name, machine.name)
    assert(['localhost', '127.0.0.1', '[::1]'].includes(new URL(machine.host.origin).hostname))
    assert.equal(peers(machine).length, 0)
    assert.equal(granted(machine).length, 0)
    assert(!existsSync(join(machine.host.state, 'bootstrap.txt')))
  }
  assert.equal(new Set(all.map(m => m.host.home)).size, 4)
  assert.equal(new Set(all.map(m => state(m, 'identity').id)).size, 4)
  evidence('A01', '四台空白主机分别登记', '四个独立目录和身份，初始配对及委托均为空，一次性引导凭据已移除', hub)
  await devices(ctx)
  evidence('A03', '普通浏览器无管理权，仅能自行撤销', '两个临时浏览器分别自撤与管理员撤销，刷新后均需重新登录', hub)
  await invalidInvitations(ctx, full)
  const limits = list => [...new Set(['collection.read', ...list])].sort()
  const first = limits(grants)
  const second = limits(otherGrants)
  assert(first.length <= 128 && second.length <= 128)
  const used = await pairConsoles(hub, target, first)
  await rejectedInvitation(other, used)
  await pairConsoles(hub, other, second)
  assert.deepEqual(granted(target), first)
  assert.deepEqual(granted(other), second)
  assert.equal(peers(hub).length, 2)
  await page.bringToFront()
  await button(page, '登录与权限').click()
  await button(page.getByRole('dialog', { name: '登录与权限' }), '退出登录').click()
  await loginAdmin(page)
  evidence('A02', '中心凭通行密钥重新登录', '配对后退出并重新登录，无需重新获取管理链接', hub)
  await openPairing(page)
  for (const node of [target, other]) {
    const peer = peers(hub).find(p => p.identity.name === node.name)
    const [owner] = peers(node)
    assert.equal(peer.identity.id, state(node, 'identity').id)
    assert.equal(owner.identity.id, state(hub, 'identity').id)
    assert.equal(state(node, 'management.delegation.v1').destination, owner.identity.id + ':' + fingerprint(owner))
    const card = peerCard(page, node.name)
    await card.getByText('在线', { exact: true }).waitFor()
    assert.equal(await card.locator('code').innerText(), fingerprint(peer))
  }
  evidence('A08', '两端核对后配对，拒绝已消费的邀请码', '甲乙委托和双方指纹一致，复用邀请未产生配对或授权', hub)
  await closeManagement(page)
  await Promise.all([target.page.close(), other.page.close(), standalone.page.close()])
  await ctx.go(other)
  await button(page, '管理中心').click()
  await button(management(page), '采集计划').click()
  await management(page).getByText('当前只能查看采集计划。').waitFor()
  assert(await management(page).getByRole('checkbox', { name: '读取会话用量' }).isDisabled())
  await closeManagement(page)
  assert.equal(ctx.context.pages().length, 1)
  evidence('A06', '未授予采集写权限的对照节点不可修改', '两台节点及单机引导页已关闭，中心切到乙时只能查看采集计划', other)
}
