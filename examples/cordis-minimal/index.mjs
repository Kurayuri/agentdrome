import { definePlugin } from '@agentdrome/cordis-sdk'
import manifest from './manifest.json' with { type: 'json' }

export const apply = definePlugin(manifest, ctx => {
  ctx.ad.handle('brief.help', () => ({
    message: 'brief.show reads the saved request count from telemetry.summary.',
  }))
  ctx.ad.handle('brief.show', async () => {
    const summary = /** @type {{ requests: number }} */ (await ctx.ad.call('telemetry.summary', {}))
    if (!Number.isSafeInteger(summary.requests) || summary.requests < 0) throw new Error('invalid count')
    return { requests: summary.requests }
  })
})
