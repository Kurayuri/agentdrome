import type { Provider } from '../Accounts'
import { record, type Action, type Fields } from '../contracts'

export type Pin = Pick<Provider, 'id' | 'revision'>
export type Rule = {
  caller: string
  revision: number
  enabled: boolean
  providers: Pin[]
  models: string[]
  concurrency: number
  daily_budget: number
}
export type Caller = Rule & { used: number; remaining: number; active: number; clock_skew: boolean }
export type Plan = { app: string; before: Rule | null; after: Rule }

export function callerAction(actions: Action[], app: string, name: string) {
  return actions.find(
    (a) =>
      a.plugin === 'callers' &&
      a.app === app &&
      a.instance === 'default' &&
      a.capability.id === 'caller.' + name &&
      a.capability.visibility === 'local' &&
      a.capability.effect === (['save', 'revoke'].includes(name) ? 'write' : 'read'),
  )
}

export function eligible(items: Provider[], app: string) {
  return items.filter(
    (p) =>
      p.app === app &&
      p.custody === 'local' &&
      p.assigned === false &&
      (app === 'codex'
        ? ['responses', 'chat', 'anthropic'].includes(p.protocol)
        : app === 'agy' && p.protocol === 'gemini'),
  )
}

export const pinned = (a: Pin, b: Pin) => a.id === b.id && a.revision === b.revision
const positive = (n: unknown): n is number => Number.isSafeInteger(n) && Number(n) > 0

function validRule(value: unknown): value is Rule {
  return (
    record(value) &&
    typeof value.caller === 'string' &&
    !!value.caller &&
    positive(value.revision) &&
    typeof value.enabled === 'boolean' &&
    positive(value.concurrency) &&
    value.concurrency <= 64 &&
    positive(value.daily_budget) &&
    value.daily_budget <= 1_000_000 &&
    Array.isArray(value.providers) &&
    value.providers.length > 0 &&
    value.providers.length <= 16 &&
    value.providers.every((p) => record(p) && typeof p.id === 'string' && !!p.id && positive(p.revision)) &&
    Array.isArray(value.models) &&
    value.models.length > 0 &&
    value.models.length <= 32 &&
    value.models.every((m) => typeof m === 'string' && !!m)
  )
}

function sameLimits(a: Rule, b: Rule) {
  return (
    a.concurrency === b.concurrency &&
    a.daily_budget === b.daily_budget &&
    a.providers.length === b.providers.length &&
    a.providers.every((p, i) => pinned(p, b.providers[i])) &&
    a.models.length === b.models.length &&
    a.models.every((m, i) => m === b.models[i])
  )
}

export function isPlan(value: unknown): value is Plan {
  return (
    record(value) &&
    typeof value.app === 'string' &&
    (value.before === null || validRule(value.before)) &&
    validRule(value.after)
  )
}

export function samePlan(result: unknown, preview: unknown) {
  const same = (a: Rule | null, b: Rule | null) =>
    a && b
      ? a.caller === b.caller && a.revision === b.revision && a.enabled === b.enabled && sameLimits(a, b)
      : a === b
  return (
    isPlan(result) &&
    isPlan(preview) &&
    result.app === preview.app &&
    same(result.before, preview.before) &&
    same(result.after, preview.after)
  )
}

// The host revalidates the plan and consumes one confirmation. Check both
// user intent and the returned revision before displaying a successful change.
export function matchesPlan(value: unknown, action: Action, input: Fields): value is Plan {
  if (!isPlan(value) || value.app !== action.app) return false
  const { before, after } = value
  if (
    typeof input.revision !== 'number' ||
    after.caller !== input.caller ||
    after.revision !== input.revision + 1
  )
    return false
  if (
    input.revision === 0
      ? before !== null
      : !before || before.revision !== input.revision || before.caller !== input.caller
  )
    return false
  if (action.capability.id === 'caller.revoke')
    return !!before && before.enabled && !after.enabled && sameLimits(before, after)
  const expected = { ...input, enabled: true, revision: after.revision }
  return after.enabled && validRule(expected) && sameLimits(expected, after)
}
