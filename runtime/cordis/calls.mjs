import { AsyncLocalStorage } from 'node:async_hooks'
import { performance } from 'node:perf_hooks'
import { check, encode, Fault, fields, validId } from './protocol.mjs'

const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/
const errors = new Set(['forbidden', 'unavailable', 'cancelled', 'timeout', 'busy', 'size_limit', 'callback_failed'])

export function validGeneration(value) {
  return typeof value === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(value)
    && BigInt(value) <= 0xffff_ffff_ffff_ffffn
}

export function validUuid(value) {
  return typeof value === 'string' && uuid.test(value)
}

function remember(window, id, value = true) {
  window.set(id, value)
  if (window.size > 256) window.delete(window.keys().next().value)
}

// Only the private host can grant a service on this invocation. Neither the
// parent handle nor a way to choose another target is exposed to handlers.
export class Calls {
  #context = new AsyncLocalStorage()
  #sequence = 0
  #encoding = false
  #parents = new Map()
  #pending = new Map()
  #retired = new Map()
  #late = new Map()

  async invoke(params, scope, enqueue) {
    const { call_id: id, generation, services, phase, remaining_ms: budget, capability } = params
    check(validUuid(id) && !this.#parents.has(id) && !this.#retired.has(id)
      && phase === 'query' && Number.isInteger(budget) && budget > 0 && budget <= 90_000)
    check(services !== null && typeof services === 'object' && !Array.isArray(services))
    const names = Object.keys(services)
    check(names.length <= 256 && names.every(name => validId(name) && services[name] === 1))
    check(this.#parents.size < 16, 'busy')
    const controller = new AbortController()
    const done = Promise.withResolvers()
    const parent = {
      id, generation, scope, enqueue, controller, deadline: performance.now() + budget,
      token: Symbol(), grants: new Set(names), used: new Set(scope.required(capability)),
      count: 0, pending: new Set(), status: null, done: done.promise,
    }
    this.#parents.set(id, parent)
    const timer = setTimeout(() => this.#abort(parent, 'timeout'), budget)
    try {
      const send = (name, input) => this.#call(parent, name, input)
      return await this.#context.run(parent.token, () =>
        scope.invoke(capability, params.input, { phase, signal: controller.signal }, names, send))
    } finally {
      clearTimeout(timer)
      this.#expire(parent)
      if (parent.pending.size) this.#abort(parent, 'invoke_failed')
      this.#parents.delete(id)
      remember(this.#retired, id)
      done.resolve()
      if (parent.status) throw new Fault(parent.status)
      parent.status = 'finished'
    }
  }

  #expire(parent) {
    if (performance.now() >= parent.deadline) this.#abort(parent, 'timeout')
  }

  #call(parent, capability, input) {
    const deferred = Promise.withResolvers()
    // An abandoned promise must fail its parent without crashing other scopes.
    deferred.promise.catch(() => {})
    try {
      this.#expire(parent)
      // A listener, or another live invocation, cannot borrow this proxy.
      check(this.#context.getStore() === parent.token && !parent.status
        && parent.grants.has(capability), 'cancelled')
      parent.used.add(capability)
      check(++parent.count <= 256 && parent.pending.size < 16 && this.#pending.size < 64, 'busy')
      check(!this.#encoding && Number.isSafeInteger(this.#sequence + 1), 'busy')
      const id = 'cb:' + (this.#sequence + 1)
      const params = { parent: parent.id, generation: parent.generation, capability, input }
      // Accessors and toJSON hooks can reenter user code during serialization.
      let text
      this.#encoding = true
      try {
        text = encode({ jsonrpc: '2.0', id, method: 'call', params })
      } finally {
        this.#encoding = false
      }
      this.#expire(parent)
      check(!parent.status, 'cancelled')
      const ticket = { ...deferred, parent, receipt: { sent: false }, started: false }
      parent.enqueue(text, ticket)
      this.#sequence++
      this.#pending.set(id, ticket)
      parent.pending.add(id)
    } catch (error) {
      deferred.reject(error instanceof Fault ? error : new Fault('invoke_failed'))
    }
    return deferred.promise
  }

  reply(frame) {
    const { id } = frame
    const failed = Object.hasOwn(frame, 'error')
    fields(frame, ['jsonrpc', 'id', failed ? 'error' : 'result'], 'invalid_request')
    if (failed) {
      fields(frame.error, ['code', 'message', 'data'], 'invalid_request')
      fields(frame.error.data, ['code'], 'invalid_request')
      check(frame.error.code === -32000 && frame.error.message === 'Cordis callback failed'
        && errors.has(frame.error.data.code), 'invalid_request')
    }
    const late = this.#late.get(id)
    if (late) {
      check(late.sent, 'invalid_request')
      this.#late.delete(id)
      return
    }
    const ticket = this.#pending.get(id)
    check(ticket?.receipt.sent, 'invalid_request')
    this.#pending.delete(id)
    ticket.parent.pending.delete(id)
    if (failed) ticket.reject(new Fault(frame.error.data.code))
    else ticket.resolve(frame.result)
  }

  #abort(parent, reason) {
    if (parent.status) return
    parent.status = reason
    parent.controller.abort()
    for (const id of parent.pending) {
      const ticket = this.#pending.get(id)
      this.#pending.delete(id)
      // Retain only the write receipt, never a handler, parent or payload.
      if (ticket.started) remember(this.#late, id, ticket.receipt)
      ticket.reject(new Fault(reason))
    }
    parent.pending.clear()
  }

  cancel(params) {
    fields(params, ['call_id', 'generation'], 'invalid_request')
    check(validUuid(params.call_id) && validGeneration(params.generation), 'invalid_request')
    const parent = this.#parents.get(params.call_id)
    // A valid notification can cross a completed response on the other pipe.
    if (parent?.generation === params.generation) this.#abort(parent, 'cancelled')
  }

  stop(scope, removed) {
    const pending = []
    for (const parent of this.#parents.values()) {
      if (scope && parent.scope !== scope) continue
      if (removed) {
        // A previously unused optional service may disappear while another
        // handler runs. Revoke its proxy for good without killing that handler.
        for (const name of removed) parent.grants.delete(name)
        if (parent.used.isDisjointFrom(removed)) continue
      }
      this.#abort(parent, 'cancelled')
      pending.push(parent.done)
    }
    // Cordis delays disposal of the handler fiber, but its owner may have an
    // effect shared across handlers. Drain them before releasing the owner.
    return Promise.all(pending)
  }
}
