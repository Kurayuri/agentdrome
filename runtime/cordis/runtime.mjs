import { createHash } from 'node:crypto'
import { constants } from 'node:fs'
import { open, realpath } from 'node:fs/promises'
import { isAbsolute } from 'node:path'
import { pathToFileURL } from 'node:url'
import cordis from '@deepseek-ai/cordis/package.json' with { type: 'json' }
import { check, Fault, fields, validId } from './protocol.mjs'
import { mountScope } from './scope.mjs'

const address = ['app', 'instance', 'generation']

function scopeKey(params, extra = []) {
  fields(params, [...address, ...extra])
  const { app, instance, generation } = params
  check((app === '' || validId(app)) && validId(instance)
    && typeof generation === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(generation)
    && BigInt(generation) <= 0xffff_ffff_ffff_ffffn)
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
      check(meta.isFile() && meta.nlink === 1, 'entry_mismatch')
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
  #identity
  #entry
  #scopes = new Map()
  #retired = new Map()

  async request(method, params) {
    if (method === 'hello') return this.#hello(params)
    check(this.#identity, 'invalid_state')
    switch (method) {
      case 'mount': return this.#mount(params)
      case 'invoke': {
        const key = scopeKey(params, ['capability', 'input'])
        check(validId(params.capability))
        return this.#current(key, params.generation).invoke(params.capability, params.input)
      }
      case 'unmount': {
        const key = scopeKey(params)
        const scope = this.#current(key, params.generation)
        this.#scopes.delete(key)
        this.#retired.set(key, BigInt(params.generation))
        await scope.close()
        return { status: 'disposed', plugin: this.#identity.plugin, ...params }
      }
      default: throw new Fault('method_not_found')
    }
  }

  #hello(params) {
    check(!this.#identity, 'invalid_state')
    fields(params, ['protocol', 'plugin', 'sha256', 'mode'])
    const { plugin, sha256, mode } = params
    const nodeMajor = Number(process.versions.node.split('.')[0])
    check(params.protocol === 1 && nodeMajor === 24 && cordis.version === '4.3.0', 'incompatible_runtime')
    check(validId(plugin) && typeof sha256 === 'string' && /^[a-f0-9]{64}$/.test(sha256)
      && ['service', 'cli'].includes(mode), 'identity_mismatch')
    this.#identity = Object.freeze({ plugin, sha256, mode })
    return { protocol: 1, node_major: nodeMajor, cordis: cordis.version, ...this.#identity }
  }

  #current(key, generation) {
    const scope = this.#scopes.get(key)
    check(scope && scope.generation === generation, 'stale_generation')
    return scope
  }

  async #mount(params) {
    const key = scopeKey(params, ['entry', 'capabilities'])
    const { app, instance, generation, capabilities } = params
    const { plugin, sha256, mode } = this.#identity
    check(!this.#scopes.has(key), 'invalid_state')
    check(BigInt(generation) > (this.#retired.get(key) ?? -1n), 'stale_generation')
    check(Array.isArray(capabilities) && capabilities.length > 0 && capabilities.length <= 256
      && capabilities.every(id => validId(id) && !id.startsWith('plugin.'))
      && new Set(capabilities).size === capabilities.length, 'capability_mismatch')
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
    const scope = await mountScope(entry.apply, { plugin, app, instance, generation, mode }, capabilities)
    this.#scopes.set(key, scope)
    return { status: 'ready', plugin, sha256, app, instance, generation, capabilities }
  }

  async close() {
    const results = await Promise.allSettled([...this.#scopes.values()].map(scope => scope.close()))
    this.#scopes.clear()
    check(results.every(result => result.status === 'fulfilled'), 'cleanup_failed')
  }
}
