import assert from 'node:assert/strict'
import { buildReleases, grants } from '../updates-fixture.mjs'
import { runWave } from '../updates-wave.mjs'

export { grants }
export const otherGrants = grants

export async function installation(ctx) {
  const releases = await buildReleases()
  ctx.cleanup(() => releases.close())
  ctx.releases = releases.builds
  const options = releases.settings
  return { hub: options, target: options, other: options, standalone: options }
}

export async function run(ctx) {
  // The target's enrollment page has been closed. The standalone W15 test
  // additionally changes grants at that endpoint while expansion is pending.
  await runWave(ctx, { disconnect: true, changeGrant: false })
  assert.equal(ctx.context.pages().length, 1)
  assert(ctx.context.pages()[0] === ctx.hub.page)
  ctx.evidence('A02', '中心切版和回退后原管理员仍可用浏览器凭据登录', '同一标签页两次重登，回读原升级批次，甲乙均恢复在线', ctx.hub)
}
