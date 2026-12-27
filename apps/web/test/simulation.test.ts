import { expect, it } from 'vitest'
import { available, batch, reason, report, sample } from '../src/analysis/simulation/comparison'
import type { Dashboard } from '../src/dashboard'

function context() {
  const action = {
    plugin: 'simulation',
    app: 'codex',
    instance: 'default',
    capability: { id: 'simulation.compare', visibility: 'local', effect: 'read' },
  }
  return {
    local: { id: 'home' },
    actions: [action],
    snapshot: {
      supports_expected_plugin: true,
      node: { online: true, id: 'home' },
      plugins: [
        {
          enabled: true,
          builtin: true,
          status: 'ready',
          manifest: { id: 'simulation', permissions: [] as string[], requires: [] as string[] },
        },
      ],
    },
  }
}

it('limits comparison to a pinned, permission-free local simulator', () => {
  const ctx = context()
  const view = ctx as unknown as Dashboard
  expect(available(view, 'codex')).toBe(ctx.actions[0])
  expect(available(view, 'agy')).toBeUndefined()
  for (const change of [
    (c: typeof ctx) => (c.snapshot.node.id = 'other'),
    (c: typeof ctx) => (c.snapshot.node.online = false),
    (c: typeof ctx) => (c.snapshot.supports_expected_plugin = false),
    (c: typeof ctx) => (c.snapshot.plugins[0].manifest.permissions = ['network']),
    (c: typeof ctx) => (c.snapshot.plugins[0].manifest.requires = ['provider.resolve']),
    (c: typeof ctx) => (c.snapshot.plugins[0].enabled = false),
    (c: typeof ctx) => (c.snapshot.plugins[0].builtin = false),
    (c: typeof ctx) => (c.actions[0].plugin = 'replacement'),
    (c: typeof ctx) => (c.actions[0].capability.effect = 'write'),
  ]) {
    const next = context()
    change(next)
    expect(available(next as unknown as Dashboard, 'codex')).toBeUndefined()
  }
})

it('validates bounded synthetic fields before sending edited samples', () => {
  const example = sample('agy', 0, 128, true)
  expect(batch(example).requests[0].protocol).toBe('gemini')
  for (const value of [
    { ...example, prompt: 'text' },
    { ...example, requests: [{ ...example.requests[0], model: 'https://example.invalid' }] },
    { ...example, requests: [{ ...example.requests[0], model: 'sk-example' }] },
    { ...example, requests: [{ ...example.requests[0], input: -1 }] },
    { ...example, requests: example.requests.slice().reverse() },
    { ...example, candidates: example.candidates.concat(example.candidates) },
    { ...example, fixed: 7 },
    { ...example, pools: [] },
    { ...example, pools: [{ ...example.pools[0], reset_at: 0 }] },
    { ...example, candidates: [{ ...example.candidates[0], rates: { input: '1e-10' } }] },
    sample('codex', 125, 129),
  ])
    expect(() => batch(value)).toThrow()
})

function result() {
  return {
    version: 1,
    network: false,
    policies: ['fixed', 'ordered', 'adaptive'].map((policy) => ({
      policy,
      selected: 2,
      stopped: 0,
      switches: 0,
      estimated_usd: '0.300000000000000001',
      unknown_requests: 0,
      unknown_quota_requests: 2,
      over_quota_requests: 0,
      decisions: [0, 1].map((index) => ({
        index,
        provider_id: 1,
        model: 'demo',
        reason: 'fixed',
        estimated_usd: index ? '0.2' : '0.100000000000000001',
        candidates: [1, 2, 3].map((id) => ({
          id,
          quota: 'unknown',
          remaining: null,
          pressure_bps: null,
          reason: 'unknown_health',
        })),
      })),
    })),
  }
}

it('checks per-request scope and accounting without rounding to floating point', () => {
  const source = batch(sample('codex'))
  const plans = report(result(), source)
  expect(plans[2]).toMatchObject({ subtotal: '0.300000000000000001', unknown: 0, quotaUnknown: 2 })
  expect(reason('lost_on_intent_match')).toBe('落选 · 符合请求意图')
  expect(reason('constructor')).toBe('constructor')
  const mismatches = [
    { estimated_usd: '0.3' },
    { unknown_requests: 1 },
    { unknown_quota_requests: 1 },
    { over_quota_requests: 1 },
    { switches: 1 },
    { policy: 'unreviewed' },
  ]
  for (const edit of mismatches) {
    const wrong = result()
    Object.assign(wrong.policies[0], edit)
    expect(() => report(wrong, source)).toThrow()
  }
  const reply = result()
  reply.policies[0].decisions[0].provider_id = 2
  expect(() => report(reply, source)).toThrow()
  expect(() => report({ ...result(), network: true }, source)).toThrow()
})

it('distinguishes an unpriced route from a request without a route', () => {
  const reply = result()
  const p = reply.policies[2]
  Object.assign(p, {
    selected: 1,
    stopped: 1,
    unknown_requests: 1,
    unknown_quota_requests: 1,
    estimated_usd: '0',
  })
  Object.assign(p.decisions[0], { estimated_usd: null })
  Object.assign(p.decisions[1], {
    estimated_usd: null,
    provider_id: null,
    model: null,
    reason: 'no_eligible_route',
  })
  const compared = report(reply, batch(sample('codex')))[2]
  expect(compared).toMatchObject({ unknown: 1, stopped: 1, selected: 1, subtotal: null })
  expect(compared.decisions[1].route).toBeUndefined()
  Object.assign(p, { unknown_requests: 0 })
  Object.assign(p.decisions[0], { estimated_usd: '0' })
  expect(report(reply, batch(sample('codex')))[2].subtotal).toBe('0')
})
