import { expect, it } from 'vitest'
import { appName, type Schema } from '../src/contracts'
import { accountChoices, compatibleSave, nativeApps, protocols, providerChoices } from '../src/native/catalog'
import { instanceCommand, loginCommand } from '../src/native/commands'

const native = { app: 'demo-cli', native: true, direct: null, proxy_only: [] }
const relay = { app: 'test-cli', native: false, direct: null, proxy_only: ['chat'] }
const api = { app: 'api-client', native: true, direct: 'new-protocol', proxy_only: ['chat'] }
const rows = [native, relay, api]
const schema: Schema = {
  'x-native-apps': rows,
  properties: {
    app: { enum: rows.map((r) => r.app) }, kind: { enum: ['native', 'api_key'] },
    custody: { enum: ['local', 'hub'] }, protocol: { enum: ['native', 'chat', 'new-protocol'] },
  },
}

it('takes a subset of the advertised enums and keeps the two legacy clients on old schemas', () => {
  expect(appName('demo-cli')).toBe('demo-cli')
  expect(nativeApps({ properties: schema.properties })).toEqual([])
  expect(nativeApps({}).map((entry) => entry.app)).toEqual(['codex', 'agy'])
  expect(nativeApps({ ...schema, properties: { app: { enum: ['demo-cli'] } } })).toEqual([native])
  const local = { kind: 'api_key', custody: 'local' }
  expect(protocols({}, { ...local, app: 'codex' })).toEqual(['responses', 'chat', 'anthropic'])
  expect(protocols({}, { ...local, app: 'codex', custody: 'hub' })).toEqual(['responses'])
  expect(protocols({}, { ...local, app: 'agy' })).toEqual(['gemini'])
  expect(protocols(schema, { ...local, app: 'api-client' })).toEqual(['new-protocol', 'chat'])
  expect(protocols(schema, { ...local, app: 'api-client', custody: 'hub' })).toEqual(['new-protocol'])
  const limited = { ...schema, properties: { ...schema.properties, protocol: { enum: ['chat'] } } }
  expect(protocols(limited, { ...local, app: 'api-client', custody: 'hub' })).toEqual([])
})

it.each([
  null, 'manifest', [null], [native, native], [{ ...native, native: 1 }],
  [{ ...native, direct: 'native' }], [{ ...native, app: 'a; command' }],
  [{ ...api, proxy_only: ['new-protocol'] }], [{ ...api, proxy_only: ['chat', 'chat'] }],
].map((data) => ({ data })))('refuses invalid app metadata without invoking legacy fallbacks %#', ({ data }) => {
  expect(nativeApps({ ...schema, 'x-native-apps': data })).toEqual([])
})

it('guards the actual submitted account, custody and provider metadata', () => {
  expect(accountChoices(schema, 'demo-cli', 'native', true).kind.map((k) => k.value)).toEqual(['native'])
  expect(accountChoices(schema, 'test-cli', 'api_key', true).custody.map((c) => c.value)).toEqual(['local'])
  const account = { app: 'demo-cli', kind: 'native', custody: 'local' }
  expect(compatibleSave(schema, account, true)).toBe(true)
  for (const fields of [{ api_key: 'synthetic' }, { custody: 'hub' }, { nodes: ['test'] }, { kind: 'api_key' }]) {
    expect(compatibleSave(schema, { ...account, ...fields }, true)).toBe(false)
  }
  const options = [
    { ...account, value: 'accepted', label: 'native' },
    { ...account, value: 'wrong-kind', kind: 'api_key', label: 'API' },
    { ...account, value: 'wrong-custody', custody: 'hub', label: 'hub' },
  ]
  const choices = providerChoices(schema, options, account.app, 'accepted')
  expect(choices.account_id.map((a) => a.value)).toEqual(['accepted'])
  const provider = { app: account.app, account_id: 'accepted', protocol: 'native' }
  expect(compatibleSave(schema, provider, false, options)).toBe(true)
  for (const fields of [{ protocol: 'chat' }, { base_url: 'https://example.invalid' }, { balance_method: 'deepseek' }]) {
    expect(compatibleSave(schema, { ...provider, ...fields }, false, options)).toBe(false)
  }
})

it('requires the exact stored UUID spelling when displaying a managed login command', () => {
  const canonical = '00112233-4455-6677-8899-aabbccddeeff'
  const guide = (id: string) => 'agentdrome launch codex --account ' + id + ' -- login'
  const upper = canonical.toUpperCase()
  for (const id of [upper, upper.replaceAll('-', ''), '{' + canonical + '}', 'urn:uuid:' + canonical]) {
    expect(loginCommand(guide(id), 'codex', id)).toBe(true)
    expect(loginCommand(guide(id), 'codex', canonical)).toBe(false)
  }
  for (const id of [canonical.slice(1), canonical + ' --other', canonical.replace('-', ''), '{' + canonical]) {
    expect(loginCommand(guide(id), 'codex', id)).toBe(false)
  }
})

it('accepts only a host-formatted launch for the selected account or instance', () => {
  const id = 'aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa'
  const launch = "agentdrome --home '/tmp/demo space' launch demo-cli"
  const login = launch + ' --account ' + id + ' -- login'
  const cli = launch + ' --instance ' + id
  expect(loginCommand(launch + ' -- login', native.app, undefined)).toBe(true)
  expect(loginCommand(login, native.app, id)).toBe(true)
  expect(instanceCommand(cli, native.app, id)).toBe(true)
  expect(instanceCommand(cli, native.app, id.replace('a', 'b'))).toBe(false)
  expect(loginCommand(login, native.app, undefined)).toBe(false)
  expect(loginCommand(login, 'other', id)).toBe(false)
  expect(loginCommand('codex login', 'codex', undefined)).toBe(true)
  expect(loginCommand('codex login extra', 'codex', undefined)).toBe(false)
  expect(loginCommand('agentdrome --home "${AGENTDROME_HOME:?请在目标终端设置 AGENTDROME_HOME}" launch agy --account ' + id, 'agy', id)).toBe(true)
  expect(instanceCommand('agentdrome launch codex --instance ' + id + ' extra', 'codex', id)).toBe(false)
  for (const changed of [login + ' extra', login + '\n', login.replace('space', "space' --other '"), cli]) {
    expect(loginCommand(changed, native.app, id)).toBe(false)
  }
})
