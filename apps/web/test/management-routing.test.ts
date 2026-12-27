import { afterEach, expect, it, vi } from 'vitest'
import { apiClient } from '../src/api'
import type { Action, Capability } from '../src/contracts'
import { destination } from '../src/management/destination'
import { panels } from '../src/management/Navigation'

function action(id: string, effect: Capability['effect'] = 'write'): Action {
  return {
    app: 'example', plugin: 'example', instance: 'default',
    capability: {
      id, effect, version: 1, title: id, description: '', visibility: 'public',
      resource: '', input_schema: {}, output_schema: {}, presentation: '',
    },
  }
}

afterEach(() => vi.unstubAllGlobals())

it('routes old change forms to a fixed management panel without carrying form data', () => {
  for (const [id, expected] of Object.entries({
    'account.save': 'accounts', 'account.assign': 'accounts', 'migration.providers': 'accounts',
    'provider.activate': 'providers', 'caller.save': 'providers', 'plugin.disable': 'plugins',
    'projects.apply': 'projects', 'telemetry.sync': 'refresh', 'instance.save': 'handoff',
    'telemetry.reprice': 'pricing', 'telemetry.retry': 'ledger', 'session_migration.restore': 'sessions',
    'runtime.start': 'native', 'resources.save': 'projects', 'price-rules.save': 'pricing',
  })) {
    expect(destination(action(id))).toBe(expected)
    expect(Object.hasOwn(panels, expected)).toBe(true)
  }
  expect(destination(action('account.login', 'read'))).toBe('login')
  expect(destination(action('lmfpd.inspect', 'read'))).toBe('automation')
  expect(destination(action('quota.query', 'refresh'))).toBe('refresh')
  expect(destination(action('telemetry.history', 'read'))).toBeUndefined()
  expect(destination(action('__proto__.action'))).toBeUndefined()
  expect(destination(action('unrecognized.write'))).toBeUndefined()
})

it('blocks direct changes and inherited confirmation IDs before sending any administrator payload', async () => {
  const fetch = vi.fn().mockResolvedValue(new Response(JSON.stringify({ status: 'ok', result: { rows: [] } })))
  vi.stubGlobal('fetch', fetch)
  const api = apiClient('admin.' + 'a'.repeat(32) + '.' + '2'.repeat(64), vi.fn())
  for (const effect of ['refresh', 'write'] as const)
    await expect(api.invoke('n', action('test.change', effect), { content: 'not-sent' }))
      .rejects.toMatchObject({ code: 'management_required' })
  await expect(api.confirm('n', 'legacy')).rejects.toMatchObject({ code: 'management_required' })
  expect(fetch).not.toHaveBeenCalled()
  await expect(api.invoke('n', action('test.summary', 'read'), {})).resolves.toMatchObject({ status: 'ok' })
  expect(fetch).toHaveBeenCalledTimes(1)
})
