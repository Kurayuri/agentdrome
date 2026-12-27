// One continuous hub browser. Each step gets the same live hosts, credentials
// and page. No CLI business calls, pre-paired peers or injected browser state.
import assert from 'node:assert/strict'
import { chromium } from 'playwright'
import { button } from '../identity-fixture.mjs'
import { closeManagement, management, switchTarget } from '../pairing-fixture.mjs'
import { consoleHost } from '../services-fixture.mjs'
import { location, networkWatch, order, report } from './evidence.mjs'
import { enroll } from './trust.mjs'

const machines = {
  hub: { role: 'hub', name: 'W16 Central' },
  target: { role: 'node', name: 'W16 Target' },
  other: { role: 'node', name: 'W16 Control' },
  standalone: { role: 'standalone', name: 'W16 Standalone', supervised: false },
}
const args = process.argv.slice(2)
const requested = args[0]?.startsWith('--only=') ? args[0].slice(7).split(',') : undefined
assert(!args.length || args.length === 1 && requested?.every(name => name === 'trust' || order.includes(name)),
  'Use --only=development,plugins or omit the flag for the complete W16 journey')
const selected = new Set(requested)
if (['handoff', 'filters', 'sessions'].some(name => selected.has(name))) selected.add('development')
if (selected.has('analysis') || selected.has('packages')) selected.add('refresh')
const selection = requested && ['trust', ...order].filter(name => selected.has(name))
const log = report(selection)
let recentNetwork

async function deploy(ctx, steps) {
  const options = {}
  for (const { installation } of steps) {
    const settings = typeof installation === 'function' ? await installation(ctx) : installation
    for (const [key, request] of Object.entries(settings ?? {})) {
      assert(Object.hasOwn(machines, key))
      const old = options[key] ?? {}
      for (const field of Object.keys(request.env ?? {})) {
        assert(!Object.hasOwn(old.env ?? {}, field) || old.env[field] === request.env[field],
          'Conflicting fixture environment for ' + field)
      }
      options[key] = { ...old, ...request, env: { ...old.env, ...request.env },
        async prepare(host, env) {
          await old.prepare?.(host, env)
          await request.prepare?.(host, env)
        },
        args: [...(old.args ?? []), ...(request.args ?? [])] }
    }
  }
  for (const [key, defaults] of Object.entries(machines)) {
    const machine = await consoleHost(ctx.context, { ...options[key], ...defaults })
    ctx[key] = machine
    ctx.cleanup(() => machine.close())
  }
  log.build(ctx.hub, ctx.releases)
}

async function run() {
  const pending = []
  const network = networkWatch()
  const ctx = {
    cleanup(fn) { pending.unshift(fn) },
    evidence(id, expected, observed, machine = ctx.target) { log.evidence(id, expected, observed, machine) },
    async go(machine = ctx.target) {
      const page = ctx.page
      await page.bringToFront()
      if (await management(page).isVisible()) await closeManagement(page)
      if (!await button(page, '切换节点，当前 ' + machine.name).isVisible()) await switchTarget(page, machine.name)
    },
  }
  const errors = []
  try {
    log.start('installation')
    const steps = []
    for (const name of order) {
      if (!selection || selection.includes(name)) steps.push({ ...await import('./' + name + '.mjs'), name })
    }
    ctx.browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
    ctx.cleanup(() => ctx.browser.close())
    // The anonymous topology is deliberately opaque. Playwright's worker
    // blocker injects code into that frame and triggers a SecurityError.
    // Start with a clean profile and fail if any worker is registered.
    ctx.context = await ctx.browser.newContext({ locale: 'zh-CN' })
    ctx.context.on('serviceworker', () => errors.push('Unexpected service worker'))
    ctx.context.on('weberror', error => errors.push(error.error().name))
    await ctx.context.route('**/*', route => {
      if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(route.request().url()).hostname)) return route.continue()
      errors.push('Unexpected external browser request')
      return route.abort()
    })
    await deploy(ctx, steps)
    ctx.page = ctx.hub.page
    ctx.page.on('requestfailed', request => {
      if (request.resourceType() === 'fetch' && !request.serviceWorker() && request.frame() === ctx.page.mainFrame())
        network.observe(request.failure()?.errorText)
    })
    ctx.host = ctx.target.host
    for (const step of steps) await step.prepare?.(ctx)
    log.start('trust')
    const scopes = key => [...new Set(steps.flatMap(step => step[key] ?? []))]
    await enroll(ctx, scopes('grants'), scopes('otherGrants'), !selection)
    for (const step of steps) {
      log.start(step.name)
      await ctx.go()
      await step.run(ctx)
      assert.deepEqual(errors, [])
      for (const key of Object.keys(machines)) assert.equal(ctx[key].mock.errors.length, 0, 'Unexpected manager call')
    }
  } finally {
    // Teardown intentionally disconnects all hosts. Exclude those failures.
    recentNetwork = network.recent()
    for (const fn of pending) {
      try { await fn() } catch { errors.push('Fixture cleanup failed') }
    }
  }
  assert.deepEqual(errors, [])
}

try {
  await run()
  log.finish()
} catch (failure) {
  const blocked = log.finish(failure, recentNetwork)
  console.error(failure.name, location(failure),
    blocked ? 'locator.click timeout · ' + blocked : String(failure.message).split('\n')[0].slice(0, 100))
  process.exitCode = 1
}
