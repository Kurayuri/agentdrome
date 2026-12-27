import type { Action } from '../contracts'

// A shortcut only opens a typed workflow for the currently selected device.
// It transfers no arguments, credentials or authorization from the old form.
const groups: Record<string, string> = {
  account: 'accounts', delegation: 'accounts', migration: 'accounts',
  provider: 'providers', proxy: 'providers', caller: 'providers', model: 'providers',
  instance: 'handoff', runtime: 'native', hub: 'native',
  sessions: 'sessions', session_migration: 'sessions',
  projects: 'projects', mcp: 'projects', resources: 'projects',
  plugin: 'plugins', quota: 'refresh', usage: 'refresh',
  pricing: 'pricing', litellm: 'pricing', 'price-rules': 'pricing', 'price-fallback': 'pricing',
}

export function destination(action: Action): string | undefined {
  const { id, effect } = action.capability
  if (id === 'account.login' || id === 'account.verify_default') return 'login'
  if (id === 'kicker.check' || id === 'lmfpd.inspect') return 'automation'
  if (id === 'usage.collect' || id === 'quota.targets') return 'refresh'
  if (effect === 'read') return
  if (id === 'migration.providers') return 'providers'
  if (id === 'telemetry.reprice' || id === 'telemetry.import') return 'pricing'
  if (id === 'telemetry.sync' || id === 'telemetry.quota_refresh') return 'refresh'
  if (id.startsWith('telemetry.')) return 'ledger'
  const group = id.split('.')[0]
  return Object.hasOwn(groups, group) ? groups[group] : undefined
}
