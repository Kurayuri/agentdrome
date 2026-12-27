import { validGeneration, validUuid } from './calls.mjs'
import { check, Fault } from './protocol.mjs'

// Keep room for ordinary calls and lifecycle requests while listeners drain.
const maxRunning = 8
const topics = ['service.ready', 'ledger.updated']
const address = ['revision', 'subscription']
export const eventFields = new Map([
  ['subscribe', [...address, 'topics']],
  ['event', [...address, 'sequence', 'type']],
  ['unsubscribe', address],
])

function validate(method, params) {
  check(validGeneration(params.revision) && validUuid(params.subscription))
  if (method === 'subscribe') {
    const names = params.topics
    check(Array.isArray(names) && names.length > 0 && names.length <= topics.length
      && names.every(type => topics.includes(type)) && new Set(names).size === names.length)
  } else if (method === 'event') {
    check(topics.includes(params.type) && validGeneration(params.sequence) && params.sequence !== '0')
  }
}

// The host selects the scope and topics. A late packet must never reach a
// replacement mount, even when the new service uses the same logical address.
export async function dispatch(method, params, plugin, scope, changing) {
  validate(method, params)
  const current = scope?.generation === params.generation
  if (current) check(scope.events, 'invalid_state')
  const matching = current && scope.revision === params.revision
  if (method === 'subscribe') {
    check(!changing, 'busy')
    check(matching, 'stale_generation')
    scope.events.subscribe(params)
    return { status: 'subscribed', plugin, ...params }
  }
  let status = 'ignored'
  if (matching) {
    status = method === 'unsubscribe'
      ? await scope.events.retire(params.subscription)
      : await scope.events.deliver(params)
  }
  return { status, plugin, ...params }
}

export class Events {
  #listeners = new Map(topics.map(type => [type, new Set()]))
  #owner
  #current
  #running

  constructor(running) {
    this.#running = running
  }

  // Local listeners have no wire identity. Only the owner may start a
  // subscription and there is only one dispatch per accepted sequence.
  bind(ctx) {
    this.#owner = ctx.fiber
    return (type, listener) => {
      const listeners = this.#listeners.get(type)
      check(listeners && typeof listener === 'function', 'invalid_params')
      check(listeners.size < 32, 'busy')
      return ctx.effect(() => {
        const entry = { listener }
        listeners.add(entry)
        return () => { listeners.delete(entry) }
      })
    }
  }

  subscribe({ revision, subscription, topics }) {
    const old = this.#current
    if (old?.revision === revision) {
      check(old.live && old.subscription === subscription && old.topics.length === topics.length
        && old.topics.every((type, i) => type === topics[i]), 'invalid_state')
      return
    }
    check(old?.subscription !== subscription, 'invalid_state')
    this.#current = { revision, subscription, topics, live: true, sequence: 0n }
  }

  async deliver({ subscription, type, sequence }) {
    const slot = this.#current
    if (!slot?.live || subscription !== slot.subscription) return 'ignored'
    check(slot.topics.includes(type), 'capability_mismatch')
    const next = BigInt(sequence)
    if (next <= slot.sequence) return 'ignored'
    // The host keeps the coalesced dirty bits. Never queue unbounded work
    // here or silently take responsibility for a later sequence while busy.
    check(!slot.task && this.#running.size < maxRunning, 'busy')
    this.#running.add(slot)
    slot.sequence = next
    const listeners = this.#listeners.get(type)
    const hint = Object.freeze({ type })
    try {
      slot.task = this.#owner.task(async () => {
        for (const entry of [...listeners]) {
          if (!slot.live) break
          if (!listeners.has(entry)) continue
          const { listener } = entry
          await listener(hint)
        }
      })
      await slot.task
    } catch {
      if (slot.live) throw new Fault('invoke_failed')
    } finally {
      slot.task = undefined
      this.#running.delete(slot)
    }
    return slot.live ? 'handled' : 'ignored'
  }

  async retire(subscription) {
    const slot = this.#current
    if (!slot || (subscription && slot.subscription !== subscription)) return 'ignored'
    const first = slot.live
    slot.live = false
    // A listener receives no abort authority. Wait for work already started;
    // if it wedges, the host ends this worker after its bounded grace period.
    if (slot.task) await slot.task.catch(() => {})
    return first ? 'unsubscribed' : 'ignored'
  }
}
