import { createHash } from 'node:crypto'
import { constants } from 'node:fs'
import { open, realpath } from 'node:fs/promises'
import { isAbsolute } from 'node:path'
import { pathToFileURL } from 'node:url'
import cordis from '@deepseek-ai/cordis/package.json' with { type: 'json' }
import { Calls, validGeneration } from './calls.mjs'
import { dispatch, eventFields } from './events.mjs'
import { check, Fault, fields, validId } from './protocol.mjs'
import { mountScope } from './scope.mjs'

const address = ['app', 'instance', 'generation']
const mount = ['entry', 'capabilities']
const invoke = ['capability', 'input', 'call_id', 'phase', 'remaining_ms', 'services']

function dependencies(list) {
  check(Array.isArray(list) && list.length <= 256
    && list.every(id => validId(id) && !id.startsWith('plugin.')), 'capability_mismatch')
  const names = new Set(list)
  check(names.size === list.length, 'capability_mismatch')
  return names
}

function injection({ revision, inject, services, capabilities }) {
  if (revision === undefined) return
  check(validGeneration(revision))
  fields(inject, capabilities, 'capability_mismatch')
  for (const required of Object.values(inject)) dependencies(required)
  return { revision, inject, services: dependencies(services) }
}

function scopeKey(params, extra = []) {
  fields(params, [...address, ...extra])
  const { app, instance, generation } = params
  check((app === '' || validId(app)) && validId(instance) && validGeneration(generation))
  return app + ':' + instance
}

// The host passes its private, read-only copy of a single reviewed ESM entry.
// Recheck these exact bytes on every mount, before importing any plugin code.
async function entryURL(entry, digest) {
  check(typeof entry === 'string' && isAbsolute(entry) && entry.endsWith('.mjs'), 'entry_mismatch')
  try {
    check(await realpath(entry) === entry, 'entry_mismatch')
    const file = await open(entry, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
    try {
      const meta = await file.stat()
      check(meta.isFile() && meta.nlink === 1 && meta.size <= 8 * 1024 * 1024, 'entry_mismatch')
      const hash = createHash('sha256')
      for await (const chunk of file.createReadStream({ autoClose: false })) hash.update(chunk)
      check(hash.digest('hex') === digest, 'entry_mismatch')
    } finally {
      await file.close()
    }
  } catch {
    throw new Fault('entry_mismatch')
  }
  return pathToFileURL(entry).href
}

export class Runtime {
  calls = new Calls()
  #identity
  #runningEvents
  #entry
  #scopes = new Map()
  #retired = new Map()
  #changing = new Set()

  async request(method, params, enqueue) {
    if (method === 'hello') return this.#hello(params)
    check(this.#identity, 'invalid_state')
    if (eventFields.has(method)) {
      check(this.#runningEvents, 'invalid_state')
      const key = scopeKey(params, eventFields.get(method))
      return dispatch(method, params, this.#identity.plugin, this.#scopes.get(key), this.#changing.has(key))
    }
    const versioned = params != null && Object.hasOwn(params, 'revision')
    if (method === 'invoke') {
      const key = scopeKey(params, versioned ? [...invoke, 'revision'] : invoke)
      check(validId(params.capability))
      const scope = this.#current(key, params.generation)
      check(!this.#changing.has(key), 'busy')
      check(scope.revision === params.revision, 'stale_generation')
      return this.calls.invoke(params, scope, enqueue)
    }
    check(['mount', 'reconcile', 'unmount'].includes(method), 'method_not_found')
    let extra = []
    if (method === 'mount') extra = versioned ? [...mount, 'inject', 'services', 'revision'] : mount
    if (method === 'reconcile') extra = ['revision', 'services']
    const key = scopeKey(params, extra)
    check(!this.#changing.has(key), 'busy')
    this.#changing.add(key)
    try {
      if (method === 'mount') return await this.#mount(key, params)
      const scope = this.#current(key, params.generation)
      if (method === 'reconcile') return await this.#reconcile(key, params, scope)
      await this.#retire(key, scope)
      return { status: 'disposed', plugin: this.#identity.plugin, ...params }
    } finally {
      this.#changing.delete(key)
    }
  }

  async #retire(key, scope) {
    this.#scopes.delete(key)
    this.#retired.set(key, BigInt(scope.generation))
    await Promise.all([scope.events?.retire(), this.calls.stop(scope)])
    await scope.close()
  }

  async #reconcile(key, params, scope) {
    const { app, instance, generation, revision } = params
    check(scope.revision !== undefined, 'invalid_state')
    check(validGeneration(revision))
    check(BigInt(revision) > BigInt(scope.revision), 'stale_generation')
    const next = dependencies(params.services)
    const removed = scope.services.difference(next)
    await Promise.all([scope.events?.retire(), this.calls.stop(scope, removed)])
    try {
      await scope.reconcile(next, revision)
    } catch {
      // A partial transition must not preserve access under the old revision.
      await this.#retire(key, scope)
      throw new Fault('startup_failed')
    }
    return { status: 'ready', plugin: this.#identity.plugin, app, instance, generation, revision, ready: scope.ready }
  }

  #hello(params) {
    check(!this.#identity, 'invalid_state')
    fields(params, ['protocol', 'plugin', 'sha256', 'mode', 'features'])
    const { plugin, sha256, mode, features } = params
    const nodeMajor = Number(process.versions.node.split('.')[0])
    const events = mode === 'service' && features?.length === 3 && features[2] === 'events'
    check(params.protocol === 1 && nodeMajor === 24 && cordis.version === '4.3.0'
      && Array.isArray(features) && features[0] === 'call' && features[1] === 'cancel'
      && (features.length === 2 || events), 'incompatible_runtime')
    check(validId(plugin) && typeof sha256 === 'string' && /^[a-f0-9]{64}$/.test(sha256)
      && ['service', 'cli'].includes(mode), 'identity_mismatch')
    if (events) this.#runningEvents = new Set()
    this.#identity = Object.freeze({ plugin, sha256, mode })
    return { protocol: 1, node_major: nodeMajor, cordis: cordis.version, features, ...this.#identity }
  }

  #current(key, generation) {
    const scope = this.#scopes.get(key)
    check(scope && scope.generation === generation, 'stale_generation')
    return scope
  }

  async #mount(key, params) {
    const { app, instance, generation, capabilities } = params
    const { plugin, sha256, mode } = this.#identity
    check(!this.#scopes.has(key), 'invalid_state')
    // Never forget an old generation to make room for an unbounded new key.
    check(this.#retired.has(key) || this.#scopes.size + this.#retired.size < 4096, 'busy')
    check(BigInt(generation) > (this.#retired.get(key) ?? -1n), 'stale_generation')
    check(Array.isArray(capabilities) && capabilities.length > 0 && capabilities.length <= 256
      && capabilities.every(id => validId(id) && !id.startsWith('plugin.'))
      && new Set(capabilities).size === capabilities.length, 'capability_mismatch')
    const plan = injection(params)
    const url = await entryURL(params.entry, sha256)
    check(!this.#entry || this.#entry === url, 'entry_mismatch')
    this.#entry = url
    let entry
    try {
      entry = await import(url)
    } catch {
      throw new Fault('startup_failed')
    }
    check(typeof entry.apply === 'function', 'startup_failed')
    const metadata = { plugin, app, instance, generation, mode }
    const scope = await mountScope(entry.apply, metadata, capabilities, plan, this.#runningEvents)
    this.#scopes.set(key, scope)
    const receipt = { status: 'ready', plugin, sha256, app, instance, generation, capabilities }
    if (plan) Object.assign(receipt, { revision: scope.revision, ready: scope.ready })
    return receipt
  }

  async stop() {
    await Promise.all([this.calls.stop(), ...[...this.#scopes.values()].map(scope => scope.events?.retire())])
  }

  async close() {
    const results = await Promise.allSettled([...this.#scopes.values()].map(scope => scope.close()))
    this.#scopes.clear()
    check(results.every(result => result.status === 'fulfilled'), 'cleanup_failed')
  }
}
