import { Events } from './events.mjs'
import { Context } from '@deepseek-ai/cordis'
import { check, Fault, validId } from './protocol.mjs'

// A service in the Cordis registry is a factory, never a live host grant.
// Only Calls can supply the send function bound to an admitted invocation.
function proxy(id) {
  return send => Object.freeze({ version: 1, call: input => send(id, input) })
}

function injections(root, plan) {
  // Use private, bounded slots rather than passing host IDs through Cordis
  // name normalization. Optional services do not start or stop a fiber.
  const slots = new Map()
  const declarations = Object.values(plan?.inject ?? {})
  const shared = new Set(declarations[0])
  for (const required of declarations) {
    for (const id of shared) {
      if (!required.includes(id)) shared.delete(id)
    }
    for (const id of required) {
      if (!slots.has(id)) slots.set(id, { key: 'ad:service:' + slots.size, bind: proxy(id) })
    }
  }
  const key = id => slots.get(id).key
  let group

  async function publish(services) {
    const releasing = []
    for (const [id, slot] of slots) {
      if (!slot.remove || services.has(id)) continue
      releasing.push(slot.remove())
      slot.remove = undefined
    }
    // Removing a provider unloads its dependents. Wait for their disposal
    // before allowing a new activation to publish a handler under the same key.
    await Promise.all(releasing)
    for (const [id, slot] of slots) {
      if (!slot.remove && services.has(id)) slot.remove = root.provide(slot.key, slot.bind)
    }
  }

  function register(ctx, handlers) {
    const attach = async parent => {
      for (const record of handlers.values()) {
        const required = plan ? record.inject : []
        const local = required.filter(id => !shared.has(id))
        record.fiber = parent.inject(local.map(key), async child => {
          const bindings = new Map()
          for (const id of required) {
            const factory = child.get(key(id), true)
            check(factory === slots.get(id).bind, 'startup_failed')
            bindings.set(id, factory)
          }
          record.bindings = bindings
          child.effect(() => () => { record.bindings = undefined })
          child.provide(record.key, record.handler)
        })
      }
      await Promise.all([...handlers.values()].map(record => record.fiber))
    }
    // Declaration always runs, even if every handler must wait. Hoist only
    // the dependencies shared by every selected capability to the group.
    if (!shared.size) return attach(ctx)
    group = ctx.inject([...shared].map(key), attach)
    return group
  }

  async function ready(handlers, capabilities, services) {
    await publish(services)
    await group
    await Promise.all([...handlers.values()].map(record => record.fiber))
    // A settled fiber can be PENDING. A strict lookup sees only an ACTIVE
    // provider, after async initialization has actually completed.
    return capabilities.filter(id => {
      const record = handlers.get(id)
      const available = root.get(record.key, true) === record.handler && !!record.bindings
      check(available === (!plan || record.inject.every(name => services.has(name))), 'startup_failed')
      return available
    })
  }

  return { register, ready, close: () => publish(new Set()) }
}

// isolate() alone shares the event bus. An application/instance owns a full
// root, and a disposable plugin fiber below it. The root's dispose() restarts it.
export async function mountScope(apply, metadata, capabilities, plan, runningEvents) {
  const root = new Context()
  root.logger.bufferSize = 0
  const services = injections(root, plan)
  const events = runningEvents && plan ? new Events(runningEvents) : undefined
  const handlers = new Map()
  const declared = new Set(capabilities)
  let accepting = true
  let closing = false
  let failed = false
  const pending = []
  // Cordis owns the disposer. Also wait for async setup requested by the
  // entry, even when apply() omits await. Preserve the original return shape.
  const effect = (ctx, ...args) => {
    const dispose = ctx.effect(...args)
    if (accepting && typeof dispose.then === 'function') {
      pending.push(Promise.resolve(dispose).then(() => true, () => false))
    }
    return dispose
  }
  // Fiber.dispose() logs cleanup failures instead of rejecting its promise.
  root.logger.exporter({
    export(message) {
      if (closing && message.type === 'error') failed = true
    },
  })
  const owner = root.plugin({
    name: metadata.plugin,
    // A plain function with a prototype is treated as a constructor by Cordis.
    // Wrap the ESM export and keep its returned disposer on this activation.
    apply: async ctx => {
      const ad = Object.freeze({
        ...metadata,
        ...(events ? { on: events.bind(ctx) } : {}),
        capabilities: Object.freeze([...capabilities]),
        handle(capability, handler, { inject = [] } = {}) {
          check(accepting && declared.has(capability) && !handlers.has(capability)
            && typeof handler === 'function' && Array.isArray(inject) && inject.length <= 256
            && inject.every(validId) && new Set(inject).size === inject.length, 'capability_mismatch')
          const expected = plan?.inject[capability]
          check(!expected || (inject.length === expected.length
            && expected.every((id, i) => id === inject[i])), 'capability_mismatch')
          const key = 'ad:handler:' + handlers.size
          handlers.set(capability, { key, handler, inject: [...inject] })
        },
      })
      try {
        const dispose = await apply(ctx.extend({ ad, effect: (...args) => effect(ctx, ...args) }))
        if (dispose !== undefined) {
          check(typeof dispose === 'function', 'startup_failed')
          ctx.effect(() => dispose)
        }
        for (const setup of pending) check(await setup, 'startup_failed')
      } finally {
        accepting = false
      }
      check(handlers.size === declared.size, 'capability_mismatch')
      await services.register(ctx, handlers)
    },
  })

  async function close() {
    if (closing) return
    closing = true
    await events?.retire()
    await owner.dispose()
    await services.close()
    handlers.clear()
    check(!failed, 'cleanup_failed')
  }

  const scope = {
    generation: metadata.generation, close, invoke, events,
    required: id => handlers.get(id)?.inject,
    async reconcile(next, revision) {
      scope.ready = await services.ready(handlers, capabilities, next)
      scope.services = next
      scope.revision = revision
    },
  }
  try {
    await owner
    await scope.reconcile(plan?.services, plan?.revision)
  } catch (error) {
    await close()
    if (error instanceof Fault && error.code === 'capability_mismatch') throw error
    throw new Fault('startup_failed')
  }

  async function invoke(capability, input, request, names, send) {
    const record = handlers.get(capability)
    check(!closing && record?.bindings && root.get(record.key, true) === record.handler, 'capability_mismatch')
    check(!plan || names.every(name => scope.services.has(name)), 'capability_mismatch')
    const { fiber, handler, inject, bindings } = record
    check(inject.every(id => names.includes(id)), plan ? 'capability_mismatch' : 'invoke_failed')
    const proxies = Object.create(null)
    for (const name of names) proxies[name] = (bindings.get(name) ?? proxy(name))(send)
    const signal = AbortSignal.any([fiber.signal, request.signal])
    const call = Object.freeze({ ...metadata, capability, ...request, services: Object.freeze(proxies), signal })
    try {
      return await fiber.task(() => handler(input, call))
    } catch {
      throw new Fault('invoke_failed')
    }
  }
  return scope
}
