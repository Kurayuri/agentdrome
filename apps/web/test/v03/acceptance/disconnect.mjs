// Removing trust is local to the approving endpoint. The hub cannot mutate
// the other endpoint's trust store once the link has been closed.
import assert from 'node:assert/strict'
import { button } from '../identity-fixture.mjs'
import { closeManagement, openPairing, peerCard, review } from '../pairing-fixture.mjs'
import { inspect, state } from './evidence.mjs'

export async function run(ctx) {
  const { hub, other, target, page, evidence } = ctx
  await ctx.go(hub)
  await openPairing(page)
  const card = peerCard(page, target.name)
  const peers = () => state(hub, 'paired').map(peer => peer.identity.name)
  await card.getByText('在线', { exact: true }).waitFor()
  await button(card, '解除配对').click()
  await review(page, { cancel: true, expected: [target.name] })
  assert(peers().includes(target.name))
  await button(card, '解除配对').click()
  await review(page, { expected: [target.name, '对端会显示离线'] })
  await card.waitFor({ state: 'hidden' })
  assert.deepEqual(peers(), [other.name])
  await closeManagement(page)
  await page.reload()
  await openPairing(page)
  await peerCard(page, other.name).getByText('在线', { exact: true }).waitFor()
  assert.equal(await card.count(), 0)
  const removals = inspect(hub.host, 'host.sqlite3', 'SELECT entry FROM audit')
    .map(row => JSON.parse(row.entry)).filter(entry => entry.capability === 'pair.remove')
  assert.deepEqual(removals.map(row => row.message), [state(target, 'identity').id])
  await closeManagement(page)
  evidence('A09', '中心取消预演不掉线，核准后仅解除指定节点', '刷新后甲已移除，乙仍在线，中心审计记录唯一一次解除，目标本机信任需独立移除', hub)
}
