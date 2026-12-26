import { appName, record, type Fields, type Option, type Schema } from '../contracts'
import { translate } from '../ui'
import type { Account } from '../Accounts'

export type NativeApp = {
  app: string
  native: boolean
  direct: string | null
  proxy_only: string[]
}
const legacy: NativeApp[] = [
  { app: 'codex', native: true, direct: 'responses', proxy_only: ['chat', 'anthropic'] },
  { app: 'agy', native: true, direct: 'gemini', proxy_only: [] },
]
export const legacyApp = (app: string) => legacy.some((entry) => entry.app === app)

const name = (v: unknown): v is string => typeof v === 'string' && /^[a-z][a-z0-9_-]{0,95}$/.test(v)
const protocol = (v: unknown): v is string => name(v) && v !== 'native'
function valid(v: unknown): v is NativeApp {
  return record(v) && name(v.app) && typeof v.native === 'boolean' &&
    (v.direct === null || protocol(v.direct)) && Array.isArray(v.proxy_only) &&
    v.proxy_only.every(protocol) && new Set(v.proxy_only).size === v.proxy_only.length &&
    (v.direct === null || !v.proxy_only.includes(v.direct))
}

// This extension only narrows the schema's enums. An invalid declaration
// cannot opt in to the compatibility defaults of an older host.
export function nativeApps(schema: Schema): NativeApp[] {
  const apps = schema.properties?.app?.enum
  const rows = schema['x-native-apps']
  if (apps !== undefined && !Array.isArray(apps)) return []
  if (rows === undefined) return legacy.filter((r) => !apps || apps.includes(r.app))
  if (!Array.isArray(rows) || !rows.every(valid) || !Array.isArray(apps)) return []
  if (new Set(rows.map((r) => r.app)).size !== rows.length) return []
  return rows.filter((r) => apps.includes(r.app))
}

const allows = (field: Schema | undefined, value: string) =>
  field?.enum === undefined || (Array.isArray(field.enum) && field.enum.includes(value))
type AccountRef = { app?: string; kind?: string; custody?: string }

export function protocols(schema: Schema, account: AccountRef): string[] {
  const selected = nativeApps(schema).find((entry) => entry.app === account.app)
  if (!selected) return []
  const local = account.custody === 'local'
  if (!local && account.custody !== 'hub') return []
  const offered = account.kind === 'api_key'
    ? [...(selected.direct ? [selected.direct] : []), ...(local ? selected.proxy_only : [])]
    : account.kind === 'native' && selected.native && local ? ['native'] : []
  return offered.filter((p) => allows(schema.properties?.protocol, p))
}

const options = (values: string[]) => values.map((value) => ({ value, label: translate(value) }))
const applications = (schema: Schema) => nativeApps(schema).map(({ app }) => ({ value: app, label: appName(app) }))

export function accountChoices(schema: Schema, app: unknown, kind: unknown, hub: boolean) {
  const kinds = ['native', 'api_key'].filter((kind) =>
    typeof app === 'string' && allows(schema.properties?.kind, kind) &&
    protocols(schema, { app, kind, custody: 'local' }).length,
  )
  const custody = ['local', 'hub'].filter((custody) =>
    typeof app === 'string' && typeof kind === 'string' && (custody === 'local' || hub) &&
    allows(schema.properties?.custody, custody) && protocols(schema, { app, kind, custody }).length,
  )
  return {
    app: applications(schema),
    kind: options(kinds),
    custody: custody.map((value) => ({ value, label: value === 'local' ? '本机托管' : '中心托管' })),
  }
}

export function providerChoices(schema: Schema, accounts: Option[], app: unknown, id: unknown) {
  const usable = accounts.filter((a) => protocols(schema, a).length)
  const matching = usable.filter((a) => a.app === app)
  const selected = matching.find((a) => a.value === id)
  return {
    app: applications(schema).filter(({ value }) => usable.some((a) => a.app === value)),
    account_id: matching,
    protocol: options(selected ? protocols(schema, selected) : []),
  }
}

export function accountReferences(accounts: Account[], custody?: unknown): Option[] {
  return accounts.filter((a) => !custody || a.custody === custody).map((a) => ({
    value: a.id, app: a.app, kind: a.kind, custody: a.custody,
    label: [a.name, translate(a.kind), translate(a.custody)].join(' · '),
  }))
}

// Recheck the actual submitted values, including hidden identities and old
// selections after an app change. No API key is retained in component state.
export function compatibleSave(schema: Schema, fields: Fields, hub: boolean, accounts?: Option[]) {
  if (accounts) {
    const choices = providerChoices(schema, accounts, fields.app, fields.account_id)
    return choices.protocol.some((p) => p.value === fields.protocol) &&
      (fields.protocol !== 'native' || (!fields.base_url && (!fields.balance_method || fields.balance_method === 'none')))
  }
  const choices = accountChoices(schema, fields.app, fields.kind, hub)
  return choices.kind.some((k) => k.value === fields.kind) &&
    choices.custody.some((v) => v.value === fields.custody) &&
    (!fields.api_key || fields.kind === 'api_key') &&
    (fields.custody === 'hub' || !Array.isArray(fields.nodes) || !fields.nodes.length)
}
