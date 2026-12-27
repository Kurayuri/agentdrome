import { Context } from '@deepseek-ai/cordis'
import { check, Fault, validId } from './protocol.mjs'

// isolate() alone shares the event bus. An application/instance owns a full
// root, and a disposable plugin fiber below it. The root's dispose() restarts it.
export async function mountScope(apply, metadata, capabilities) {
  const root = new Context()
  root.logger.bufferSize = 0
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
        capabilities: Object.freeze([...capabilities]),
        handle(capability, handler, { inject = [] } = {}) {
          check(accepting && declared.has(capability) && !handlers.has(capability)
            && typeof handler === 'function' && Array.isArray(inject) && inject.length <= 256
            && inject.every(validId) && new Set(inject).size === inject.length, 'capability_mismatch')
          const key = 'ad:handler:' + handlers.size
          const fiber = ctx.inject([], async child => {
            child.provide(key, handler)
          })
          handlers.set(capability, { key, handler, fiber, inject: [...inject] })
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
      await Promise.all([...handlers.values()].map(record => record.fiber))
    },
  })

  async function close() {
    if (closing) return
    closing = true
    await owner.dispose()
    handlers.clear()
    check(!failed, 'cleanup_failed')
  }

  try {
    await owner
    // A settled fiber can be PENDING. Only strict service lookup sees an
    // ACTIVE provider, even if async initialization already called provide().
    for (const { key, handler } of handlers.values()) {
      check(root.get(key, true) === handler, 'startup_failed')
    }
  } catch (error) {
    await close()
    if (error instanceof Fault && error.code === 'capability_mismatch') throw error
    throw new Fault('startup_failed')
  }

  async function invoke(capability, input, request) {
    const record = handlers.get(capability)
    check(!closing && record && root.get(record.key, true) === record.handler, 'capability_mismatch')
    const { fiber, handler, inject } = record
    check(inject.every(id => Object.hasOwn(request.services, id)), 'invoke_failed')
    const signal = AbortSignal.any([fiber.signal, request.signal])
    const call = Object.freeze({ ...metadata, capability, ...request, signal })
    try {
      return await fiber.task(() => handler(input, call))
    } catch {
      throw new Fault('invoke_failed')
    }
  }

  return { invoke, close, generation: metadata.generation }
}
