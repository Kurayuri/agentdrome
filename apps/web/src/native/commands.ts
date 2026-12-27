import { record, type Action, type Fields } from '../contracts'
import { legacyApp } from './catalog'

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

// Mirror Uuid::parse_str for migrated catalog IDs. The original string is
// still required verbatim in the command and is part of the profile key.
export function identifier(value: unknown): value is string {
  if (typeof value !== 'string') return false
  if (value.startsWith('urn:uuid:')) return uuid.test(value.slice(9))
  if (value.startsWith('{') && value.endsWith('}')) return uuid.test(value.slice(1, -1))
  return uuid.test(value) || /^[0-9a-f]{32}$/i.test(value)
}

const remotePrefix = 'agentdrome --home "${AGENTDROME_HOME:?请在目标终端设置 AGENTDROME_HOME}" launch '

// The host may insert a single-quoted data directory, escaping embedded
// quotes. The adapter cannot choose a shell, extra arguments or credentials.
function matches(command: unknown, app: string, suffix: string) {
  if (typeof command !== 'string' || /[\p{Cc}\p{Cf}]/u.test(command)) return false
  if (legacyApp(app) && command === remotePrefix + app + suffix) return true
  const prefix = /^agentdrome(?: --home '\/(?:[^']|'\\'')*')? launch /.exec(command)
  return !!prefix && command.slice(prefix[0].length) === app + suffix
}

export function loginCommand(command: unknown, app: string, id: unknown) {
  if (id === undefined && legacyApp(app)) return command === (app === 'agy' ? 'agy' : 'codex login')
  if (id === undefined) return matches(command, app, ' -- login')
  return identifier(id) && matches(command, app, ' --account ' + id + (app === 'agy' ? '' : ' -- login'))
}

export function instanceCommand(command: unknown, app: string, id: unknown) {
  return identifier(id) && matches(command, app, ' --instance ' + id)
}

const revision = (v: unknown) => typeof v === 'number' && Number.isSafeInteger(v) && v > 0

// For a catalog activation or an instance edit the submitted identity must
// survive the preview and confirmation. New instance IDs are assigned on apply.
export function sameSelection(
  action: Action,
  result: unknown,
  input: Fields,
  previous: unknown,
  accountRef?: string,
) {
  const id = action.capability.id
  if (id !== 'provider.activate' && id !== 'instance.save') return true
  if (!record(result) || result.app !== action.app || result.scope !== 'managed_cli' ||
    !revision(result.account_revision)) return false
  if (record(previous) && previous.account_revision !== result.account_revision) return false
  if (id === 'provider.activate') {
    const selected = record(previous) ? previous : input
    return result.provider_id === selected.provider_id &&
      identifier(result.account_id) && (!accountRef || result.account_id === accountRef) &&
      revision(result.revision) && (!record(previous) || (previous.revision === result.revision &&
        previous.account_id === result.account_id && previous.protocol === result.protocol)) &&
      matches(result.command, action.app, '') && loginCommand(result.login, action.app, result.account_id)
  }
  const next = result.next
  const selected = record(previous) ? previous.next : input
  if (!record(selected) || !record(next) || next.id !== (selected.id ?? null) ||
      !identifier(next.account_id) || next.account_id !== selected.account_id) return false
  if (!record(previous)) return true
  const saved = result.instance
  return record(saved) && (!next.id || next.id === saved.id) && saved.account_id === next.account_id &&
    instanceCommand(result.command, action.app, saved.id)
}

// The generic inspector also renders instance and provider operations, e.g.
// when opened from the plugin page. Only show the reviewed launch syntax.
export function nativeResult(action: Action, value: unknown, accountRef?: string): unknown {
  if (Array.isArray(value)) return value.map((row) => nativeResult(action, row, accountRef))
  if (!record(value)) return value
  const op = action.capability.id
  const app = action.app
  return Object.fromEntries(Object.entries(value).map(([key, item]) => {
    if (key !== 'command' && key !== 'login') return [key, nativeResult(action, item, accountRef)]
    if (key === 'login' && op === 'provider.activate' && accountRef && loginCommand(item, app, accountRef))
      return [key, item]
    if (key === 'command') {
      const id = record(value.instance) ? value.instance.id : value.id
      if (op.startsWith('instance.') && instanceCommand(item, app, id)) return [key, item]
      if (op.startsWith('provider.') && matches(item, app, '')) return [key, item]
    }
    return [key, '请从本机账号与实例页面核对启动指引。']
  }))
}
