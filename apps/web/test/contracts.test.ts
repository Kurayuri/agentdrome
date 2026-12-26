import { describe, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import { discover, type Action, type Capability, type Plugin, type Snapshot } from '../src/contracts'
import { readFields, safeResult, secret } from '../src/fields'

export function capability(id: string, overrides: Partial<Capability> = {}): Capability {
  return {
    id,
    title: id,
    description: '',
    version: 1,
    visibility: 'public',
    effect: 'read',
    resource: '',
    presentation: '',
    input_schema: {},
    output_schema: {},
    ...overrides,
  }
}

function plugin(id: string, capabilities: Capability[], apps: string[] = []): Plugin {
  return {
    manifest: {
      id,
      name: id,
      version: '1',
      protocol: 1,
      description: '',
      capabilities,
      apps,
      instances: [],
      requires: [],
      permissions: [],
    },
    builtin: false,
    enabled: true,
    status: 'ready',
  }
}

function snapshot(plugins: Plugin[]): Snapshot {
  return {
    node: { id: 'home', name: 'test', role: 'standalone', online: true, last_seen: 1 },
    nodes: [],
    bindings: [],
    plugins,
  }
}

describe('discovery', () => {
  it('filters private, incompatible, disabled and local-only capabilities', () => {
    const disabled = plugin('stopped', [capability('system.stop')])
    disabled.enabled = false
    const s = snapshot([
      disabled,
      plugin('one', [
        capability('state.read'),
        capability('account.private', { visibility: 'private' }),
        capability('account.local', { visibility: 'local' }),
        capability('account.new', { version: 2 }),
      ]),
    ])
    expect(discover(s, true).actions.map((a) => a.capability.id)).toEqual(['state.read', 'account.local'])
    expect(discover(s, false).actions.map((a) => a.capability.id)).toEqual(['state.read'])
  })

  it('requires an explicit binding when two implementations match and exposes replacements', () => {
    const one = plugin('one', [capability('runtime.status')], ['agy'])
    one.manifest.instances = ['default', 'desktop']
    const s = snapshot([one, plugin('two', [capability('runtime.status')], ['agy'])])
    expect(discover(s, true).conflicts).toHaveLength(2)
    s.bindings = [
      { capability: 'runtime.status', plugin: 'two', app: '', instance: '' },
      { capability: 'runtime.status', plugin: 'one', app: 'agy', instance: 'desktop' },
    ]
    const resolved = discover(s, true)
    expect(resolved.actions.map((a) => [a.instance, a.plugin])).toEqual([
      ['default', 'two'],
      ['desktop', 'one'],
    ])
    expect(resolved.alternatives[0][0].plugin).toBe('one')
    one.enabled = false
    s.bindings[0].plugin = 'one'
    expect(discover(s, true).actions).toHaveLength(0)
  })

  it('uses the host group for new members and routes scheduled calls only on default instances', () => {
    const capabilities = [
      capability('job.pending'),
      capability('job.flush', { visibility: 'private' }),
      capability('job.collect'),
    ]
    const one = plugin('first', capabilities, ['codex'])
    const two = plugin('second', capabilities, ['codex'])
    one.manifest.instances = ['default', 'desktop']
    const s = snapshot([one, two])
    s.groups = [{ scope: 'application', members: capabilities.map((c) => c.id) }]
    s.bindings = [{ capability: 'job.flush', app: 'codex', instance: 'default', plugin: 'second' }]
    expect(discover(s, true).actions.map((a) => [a.capability.id, a.instance, a.plugin])).toEqual([
      ['job.pending', 'default', 'second'],
      ['job.collect', 'default', 'second'],
    ])
    s.bindings.push({ capability: 'job.collect', app: 'codex', instance: 'default', plugin: 'first' })
    expect(discover(s, true).actions).toHaveLength(0)
  })
})

describe('dynamic forms', () => {
  it('keeps typed values, treats empty secrets as absent, parses arrays and nested parameter values', () => {
    const form = new FormData()
    form.set('name', '  demo  ')
    form.set('limit', '0')
    form.set('api_key', '')
    form.append('nodes', 'east')
    form.append('nodes', 'west')
    form.set('settings', '{"safe":true}')
    expect(
      readFields(
        {
          properties: {
            name: { type: 'string' },
            limit: { type: 'integer' },
            api_key: { type: 'string', writeOnly: true },
            nodes: { type: 'array', items: { type: 'string' } },
            settings: { type: 'object' },
            quota: { type: 'boolean' },
          },
        },
        form,
      ),
    ).toEqual({ name: 'demo', limit: 0, nodes: ['east', 'west'], settings: { safe: true }, quota: false })
    expect(secret('authToken')).toBe(true)
    expect(secret('private', { writeOnly: true })).toBe(true)
    expect(secret('replace_secret')).toBe(false)
  })

  it('hides fields marked secret even if a plugin echoes them in nested results', () => {
    const input = { properties: { key: { writeOnly: true } } }
    expect(safeResult({ rows: [{ key: 'demo', name: 'a', api_key: 'b' }] }, input, {})).toEqual({
      rows: [{ key: '••••••', name: 'a', api_key: '••••••' }],
    })
  })

  it('rejects malformed JSON without putting the invalid content in the error', () => {
    const form = new FormData()
    form.set('rules', 'some-sensitive-value')
    expect(() => readFields({ properties: { rules: { type: 'array' } } }, form)).toThrow(
      'rules需要有效的 JSON 数组',
    )
  })

  it('cannot automatically invoke a refresh through the read helper', async () => {
    const api = apiClient('test', vi.fn())
    const action: Action = {
      app: 'demo',
      instance: 'default',
      plugin: 'plugin',
      capability: capability('check', { effect: 'refresh' }),
    }
    await expect(api.read('test', action, {}, new AbortController().signal)).rejects.toMatchObject({
      code: 'preview_required',
    })
  })
})
