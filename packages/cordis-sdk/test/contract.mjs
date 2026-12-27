// A real Cordis lifecycle with synthetic, invocation-bound host callbacks.
// This checks the SDK contract separately from the private J01 pipe.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { definePlugin } from '../index.mjs'

const [, , runtime, entry] = process.argv
const { Context } = await import(pathToFileURL(join(runtime, 'node_modules/@deepseek-ai/cordis/lib/index.js')))
const { apply } = await import(pathToFileURL(entry))
const address = { plugin: 'example-brief', app: 'demo', instance: 'default', generation: '7', mode: 'service' }
const summary = 'telemetry.summary'
const manifest = {
  id: address.plugin, protocol: 1, requires: [summary, 'optional'],
  capabilities: [{ id: 'brief.show', effect: 'read', inject: [summary] }],
}

function error(code) {
  return { name: 'PluginError', message: code, code }
}

function proxy(call) {
  return { [summary]: { version: 1, call } }
}

async function mount(entryPoint, scope = {}, subscriptions = {}) {
  const root = new Context()
  const handlers = new Map()
  const host = {
    ...address, ...scope, ...subscriptions,
    handle(id, handler, { inject }) {
      assert(!handlers.has(id))
      handlers.set(id, { handler, inject })
    },
  }
  const owner = root.plugin({ apply: async ctx => entryPoint(ctx.extend({ ad: host })) })
  await owner
  function invoke(services, overrides = {}, input = {}) {
    const request = {
      ...address, ...scope, signal: new AbortController().signal, capability: 'brief.show',
      services, ...overrides,
    }
    return handlers.get(request.capability).handler(input, request)
  }
  return { handlers, invoke, close: () => owner.dispose() }
}

async function sample() {
  const { handlers, invoke, close } = await mount(apply)
  assert.deepEqual(handlers.get('brief.show').inject, [summary])
  assert.deepEqual(handlers.get('brief.help').inject, [])
  const services = proxy(async (...args) => {
    assert.deepEqual(args, [{}])
    return { requests: 23 }
  })
  assert.deepEqual(await invoke(services), { requests: 23 })
  for (const changed of [
    { generation: '9' }, { plugin: 'other' }, { app: '' }, { instance: 'other' }, { mode: 'cli' },
  ]) {
    await assert.rejects(invoke(services, changed), error('scope_mismatch'))
  }
  for (const missing of [undefined, {}, Object.create(services), { [summary]: { version: 2, call() {} } }]) {
    await assert.rejects(invoke(missing), error('service_unavailable'))
  }
  assert.match((await invoke({}, { capability: 'brief.help' })).message, /telemetry\.summary/)
  await close()
  await assert.rejects(invoke(services), error('scope_mismatch'))

  const partial = await mount(apply, { generation: '8', capabilities: ['brief.help'] })
  assert.deepEqual([...partial.handlers.keys()], ['brief.help'])
  assert.match((await partial.invoke({}, { capability: 'brief.help' })).message, /brief.show/)
  await partial.close()
}

async function scope() {
  let entered = 0
  let retained
  let late
  const detached = Promise.withResolvers()
  const plugin = definePlugin(manifest, ({ ad }) => {
    retained = ad
    ad.handle('brief.show', async input => {
      entered++
      if (input.save) late = detached.promise.then(() => ad.call(summary, {}))
      return ad.call(input.id ?? summary, {})
    })
  })
  const { invoke, close } = await mount(plugin)
  await assert.rejects(retained.call(summary, {}), error('inactive_call'))
  await assert.rejects(invoke({}), error('service_unavailable'))
  assert.equal(entered, 0)
  const services = proxy(async () => 'saved')
  await assert.rejects(invoke(services, {}, { id: 'optional' }), error('service_unavailable'))
  await assert.rejects(invoke(services, {}, { id: 'hidden' }), error('undeclared_service'))
  assert.equal(await invoke({ ...services, optional: { version: 1, call: () => 2 } },
    {}, { id: 'optional' }), 2)
  let attempts = 0
  await assert.rejects(invoke(proxy(() => {
    attempts++
    throw Error('private mock information')
  })), error('service_failed'))
  assert.equal(attempts, 1)

  // The second request resolves first. Neither call may inherit the other proxy.
  const gate = Promise.withResolvers()
  const first = invoke(proxy(() => gate.promise))
  assert.equal(await invoke(services, {}, { save: true }), 'saved')
  detached.resolve()
  await assert.rejects(late, error('inactive_call'))
  gate.resolve('first')
  assert.equal(await first, 'first')
  const abort = new AbortController()
  const wait = Promise.withResolvers()
  const pending = invoke(proxy(() => wait.promise), { signal: abort.signal })
  abort.abort()
  wait.resolve('expired')
  await assert.rejects(pending, error('inactive_call'))
  await close()
}

async function lifecycle() {
  let notify
  const messages = []
  const cleanup = []
  const subscriptions = {
    on(type, listener) {
      assert.equal(type, 'ledger.updated')
      notify = listener
      return () => { cleanup.push('unsubscribe') }
    },
  }
  const plugin = definePlugin(manifest, ctx => {
    const { ad } = ctx
    assert(ad.events)
    ad.on('ledger.updated', async hint => {
      messages.push(hint)
      await assert.rejects(ad.call(summary, {}), error('inactive_call'))
    })
    ctx.effect(() => () => { cleanup.push('effect') })
    ad.handle('brief.show', async () => {
      await notify({ raw: 'sensitive' })
      return ad.call(summary, {})
    })
    return () => { cleanup.push('plugin') }
  })
  const svc = await mount(plugin, {}, subscriptions)
  assert.equal(await svc.invoke(proxy(() => 42)), 42)
  assert.deepEqual(messages, [{ type: 'ledger.updated' }])
  await svc.close()
  await notify({ raw: 'late' })
  assert.equal(messages.length, 1)
  assert.deepEqual(cleanup.sort(), ['effect', 'plugin', 'unsubscribe'])

  for (const mode of ['cli', 'service']) {
    const probe = definePlugin(manifest, ({ ad }) => {
      assert.equal(ad.events, false)
      assert.throws(() => ad.on('ledger.updated', () => {}),
        error(mode === 'cli' ? 'service_only' : 'event_unavailable'))
      ad.handle('brief.show', () => true)
    })
    const app = await mount(probe, { mode }, mode === 'cli' ? subscriptions : {})
    await app.close()
  }
}

for (const effect of ['write', 'refresh']) {
  assert.throws(() => definePlugin({ ...manifest, capabilities: [{ id: 'x', effect }] },
    () => {}), error('unsupported_effect'))
}
assert.throws(() => definePlugin({ ...manifest, requires: [] }, () => {}), error('invalid_inject'))
await assert.rejects(apply({ ad: { ...address, generation: '18446744073709551616', handle() {} } }),
  error('scope_mismatch'))
await sample()
await scope()
await lifecycle()
