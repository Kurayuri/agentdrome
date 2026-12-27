import { definePlugin, PluginError } from '@agentdrome/cordis-sdk'
import manifest from './manifest.json' with { type: 'json' }

type History = {
  observations: { status: string, metrics: { percent: number | null }[] }[]
}

export const apply = definePlugin(manifest, ctx => {
  ctx.ad.handle('brief.help', () => ({
    message: '简报只读已保存的账本。需启用用量汇总，最近一条配额的首项读数不可用时显示未知。',
  }))

  ctx.ad.handle('brief.show', async () => {
    const summary = await ctx.ad.call<{ requests: number }>('telemetry.summary', {})
    const requests = summary?.requests
    if (!Number.isSafeInteger(requests) || requests < 0) throw new Error('invalid request count')

    // Optional history is never a reason to collect new data. Project only a
    // bounded percentage, keeping the observation and account in the ledger.
    let quota_percent: number | null = null
    try {
      const history = await ctx.ad.call<History>('telemetry.quota', { limit: 1 })
      const latest = history?.observations?.[0]
      const percent = latest?.metrics?.[0]?.percent
      if (latest?.status === 'ok' && typeof percent === 'number' && percent >= 0 && percent <= 100) {
        quota_percent = percent
      }
    } catch (error) {
      if (!(error instanceof PluginError)
        || !['service_unavailable', 'service_failed'].includes(error.code)) throw error
    }
    return { requests, quota_percent }
  })
})
