// Generated offline by @agentdrome/cordis-sdk. Edit the source entry, then rebuild.
const { definePlugin, PluginError } = (function createSDK() {
  const { AsyncLocalStorage } = process.getBuiltinModule('node:async_hooks')

  class PluginError extends Error {
    constructor(code) {
      super(code)
      this.name = 'PluginError'
      this.code = code
    }
  }

  function check(valid, code) {
    if (!valid) throw new PluginError(code)
  }

  function validId(value) {
    return typeof value === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(value)
  }

  function declaration(manifest) {
    check(manifest?.protocol === 1 && validId(manifest.id), 'invalid_manifest')
    const { capabilities, requires = [], apps = [], instances = [] } = manifest
    for (const list of [requires, apps, instances]) {
      check(Array.isArray(list) && list.every(validId), 'invalid_manifest')
    }
    check(Array.isArray(capabilities) && capabilities.length > 0 && capabilities.length <= 256,
      'invalid_manifest')
    const allowed = new Set(requires)
    const handlers = new Map()
    for (const cap of capabilities) {
      check(validId(cap?.id) && !cap.id.startsWith('plugin.') && !handlers.has(cap.id)
        && (cap.version === undefined || cap.version === 1), 'invalid_manifest')
      // A write or refresh needs a host-issued phase and reviewed preview.
      // The first SDK has no such contract and must never execute either.
      check(cap.effect === 'read', 'unsupported_effect')
      const { inject = [] } = cap
      check(Array.isArray(inject) && new Set(inject).size === inject.length
        && inject.every(id => allowed.has(id)), 'invalid_inject')
      handlers.set(cap.id, Object.freeze([...inject]))
    }
    return { plugin: manifest.id, apps: new Set(apps), instances: new Set(instances), allowed, handlers }
  }

  function service(call, id) {
    check(call.services && Object.hasOwn(call.services, id), 'service_unavailable')
    const proxy = call.services[id]
    check(proxy?.version === 1 && typeof proxy.call === 'function', 'service_unavailable')
    return proxy
  }

  function definePlugin(manifest, setup) {
    const { plugin, apps, instances, allowed, handlers } = declaration(manifest)
    check(typeof setup === 'function', 'invalid_plugin')
    return async function apply(ctx) {
      const host = ctx.ad
      check(host?.plugin === plugin && typeof host.handle === 'function'
        && (host.app === '' || validId(host.app)) && validId(host.instance)
        && (apps.size === 0 || apps.has(host.app)) && (instances.size === 0 || instances.has(host.instance))
        && typeof host.generation === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(host.generation)
        && BigInt(host.generation) <= 0xffff_ffff_ffff_ffffn
        && ['cli', 'service'].includes(host.mode), 'scope_mismatch')
      const { app, instance, generation, mode } = host
      const selected = host.capabilities === undefined ? [...handlers.keys()] : host.capabilities
      check(Array.isArray(selected) && selected.length && selected.every(id => handlers.has(id))
        && new Set(selected).size === selected.length, 'capability_mismatch')
      const active = new Set(selected)
      const registered = new Set()
      const calls = new AsyncLocalStorage()
      let live = true
      let registering = true
      ctx.effect(() => () => {
        live = false
        calls.disable()
      })

      function current() {
        const request = calls.getStore()
        check(live && request?.active && !request.call.signal.aborted, 'inactive_call')
        return request.call
      }

      async function call(id, input) {
        check(allowed.has(id), 'undeclared_service')
        const request = current()
        // Only the host can bind a proxy to this exact invocation. Never
        // forward target, instance, generation or authority from the plugin.
        const proxy = service(request, id)
        let result
        try {
          result = await proxy.call(input)
        } catch {
          current()
          throw new PluginError('service_failed')
        }
        current()
        return result
      }

      function handle(id, handler) {
        check(registering && handlers.has(id) && !registered.has(id)
          && typeof handler === 'function', 'capability_mismatch')
        registered.add(id)
        if (!active.has(id)) return
        const inject = handlers.get(id)
        host.handle(id, async (input, request) => {
          check(live && !registering && request?.plugin === plugin && request.app === app
            && request.instance === instance && request.generation === generation
            && request.capability === id && request.mode === mode && request.signal?.aborted === false,
            'scope_mismatch')
          // An older host can accept the declaration without implementing
          // injection. Refuse the dependent handler before any plugin effects.
          for (const dependency of inject) service(request, dependency)
          const state = { call: request, active: true }
          try {
            return await calls.run(state, async () => {
              const result = await handler(input, Object.freeze({ capability: id, signal: request.signal }))
              current()
              return result
            })
          } finally {
            state.active = false
          }
        }, { inject })
      }

      function on(type, listener) {
        check(live && mode === 'service', 'service_only')
        check(['service.ready', 'ledger.updated'].includes(type)
          && typeof listener === 'function' && typeof host.on === 'function', 'event_unavailable')
        return ctx.effect(() => {
          let subscribed = true
          const stop = host.on(type, () => {
            // Events invalidate cached reads. Never copy payloads or inherit
            // the authority of a concurrent request into an event callback.
            if (live && !registering && subscribed) {
              return calls.run(undefined, listener, Object.freeze({ type }))
            }
          })
          check(typeof stop === 'function', 'event_unavailable')
          return () => {
            subscribed = false
            return stop()
          }
        })
      }

      const events = mode === 'service' && typeof host.on === 'function'
      const ad = Object.freeze({ plugin, app, instance, generation, mode, events, handle, call, on })
      try {
        const dispose = await setup(ctx.extend({ ad }))
        if (dispose !== undefined) {
          check(typeof dispose === 'function', 'invalid_plugin')
          ctx.effect(() => dispose)
        }
        check(selected.every(cap => registered.has(cap)), 'capability_mismatch')
      } finally {
        registering = false
      }
    }
  }

  return { definePlugin, PluginError, declaration }
})()
const manifest = JSON.parse("{\"id\":\"usage-brief-ts\",\"name\":\"用量简报\",\"version\":\"1.0.0\",\"protocol\":1,\"requires\":[\"telemetry.summary\",\"telemetry.quota\"],\"capabilities\":[{\"id\":\"brief.show\",\"title\":\"查看已保存的用量与配额\",\"effect\":\"read\",\"inject\":[\"telemetry.summary\"],\"input_schema\":{\"type\":\"object\",\"additionalProperties\":false},\"output_schema\":{\"type\":\"object\",\"properties\":{\"requests\":{\"type\":\"integer\",\"minimum\":0},\"quota_percent\":{\"type\":[\"number\",\"null\"],\"minimum\":0,\"maximum\":100}},\"required\":[\"requests\",\"quota_percent\"]}},{\"id\":\"brief.help\",\"title\":\"了解简报数据来源\",\"effect\":\"read\",\"output_schema\":{\"type\":\"object\",\"properties\":{\"message\":{\"type\":\"string\"}},\"required\":[\"message\"]}}]}")
export const apply = definePlugin(manifest, ctx => {
    ctx.ad.handle('brief.help', () => ({
        message: '简报只读已保存的账本。需启用用量汇总，最近一条配额的首项读数不可用时显示未知。',
    }));
    ctx.ad.handle('brief.show', async () => {
        const summary = await ctx.ad.call('telemetry.summary', {});
        const requests = summary?.requests;
        if (!Number.isSafeInteger(requests) || requests < 0)
            throw new Error('invalid request count');
        let quota_percent = null;
        try {
            const history = await ctx.ad.call('telemetry.quota', { limit: 1 });
            const latest = history?.observations?.[0];
            const percent = latest?.metrics?.[0]?.percent;
            if (latest?.status === 'ok' && typeof percent === 'number' && percent >= 0 && percent <= 100) {
                quota_percent = percent;
            }
        }
        catch (error) {
            if (!(error instanceof PluginError)
                || !['service_unavailable', 'service_failed'].includes(error.code))
                throw error;
        }
        return { requests, quota_percent };
    });
});
