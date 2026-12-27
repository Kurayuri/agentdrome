import { record } from '../../contracts'
import { compatibleStage, sameFilters } from '../../proxy/filterPlan'
import { pinned, pinnedFilters, validStatus, type Route, type Status } from '../../proxy/routes'
import { uuid } from './data'

type Current = NonNullable<Status['route']>
const sameFields = ['app', 'provider_id', 'provider_revision', 'account_id', 'account_revision',
  'protocol', 'model', 'name', 'base_url'] as const
const exact = (row: object, names: string[]) =>
  Object.keys(row).length === names.length && names.every(key => Object.hasOwn(row, key))

// Match the host's three canonical unsigned 32-bit components.
function release(value: string) {
  if (typeof value !== 'string') return
  const parts = value.split('.')
  const numbers = parts.map(Number)
  if (parts.length === 3 && numbers.every((n, i) =>
    Number.isInteger(n) && n >= 0 && n <= 0xffffffff && String(n) === parts[i])) return numbers
}

function earlier(from: string, target: string) {
  const current = release(target)
  const old = release(from)
  if (!old || !current || (old[0] === 0 && old[1] < 2)) return false
  const index = old.findIndex((v, i) => v !== current[i])
  return index >= 0 && old[index] < current[index]
}

function implementation(item: Route['adapter'], bundled: string) {
  return exact(item, ['id', 'version', 'digest']) && /^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$/.test(item.id) &&
    item.version.trim().length > 0 && !/\p{Cc}/u.test(item.version) &&
    (item.id === bundled ? item.digest === null : typeof item.digest === 'string' && /^[0-9a-f]{64}$/.test(item.digest))
}

// The saved route has one generation shared by every member. A preview's
// proposed route has none. Only committing at the target creates a new one.
function inspect(route: Current, app: string, saved: boolean) {
  if (!validStatus({ app, route, enabled: true, ready: false, message: '' }, app)) return
  const filters = pinnedFilters(route)
  if (!filters?.length || route.adapter.id !== 'gateway' || route.adapter.digest !== null) return
  if (!filters.every(item => compatibleStage(item.stage, app, route.protocol))) return
  if (saved && (!uuid.test(route.generation ?? '') || route.generation === '00000000-0000-0000-0000-000000000000')) return
  const { routing } = route
  if (routing && (!exact(routing, ['selector', 'weight', 'alternatives', 'allow_retry']) ||
    !implementation(routing.selector, 'routing-fixed') || routing.alternatives.some(item => !exact(item, ['weight', 'route'])))) return
  if (routing?.selector.id === 'routing-fixed' &&
      (routing.selector.version !== route.adapter.version || routing.allow_retry)) return
  const candidates = pinned(route)
  const fields = [...sameFields, 'adapter', 'filters', ...(saved ? ['generation'] : [])]
  for (const { route: row } of candidates) {
    if (!exact(row, row === route && routing ? [...fields, 'routing'] : fields) ||
        !implementation(row.adapter, 'gateway') || !uuid.test(row.provider_id) || !uuid.test(row.account_id) ||
        !row.filters?.every(filter => exact(filter, Object.keys(filters[0]))) ||
        (saved && (row as Current).generation !== route.generation)) return
  }
  return { route, filters, candidates }
}

export function pendingReapproval(status: Status, version?: string) {
  const { route, app } = status
  if (!version || !status.enabled || status.ready || !route) return
  const saved = inspect(route, app, true)
  return saved && earlier(saved.route.adapter.version, version) ? saved : undefined
}

export function checkReapproval(review: unknown, app: string, version?: string) {
  if (!version || !record(review) || review.app !== app || !record(review.before) || !record(review.after) ||
      typeof review.impact !== 'string' || !review.impact || typeof review.recovery !== 'string' || !review.recovery) return
  const before = inspect(review.before as Current, app, true)
  const after = inspect(review.after as Current, app, false)
  if (!before || !after || !earlier(before.route.adapter.version, version) || after.route.adapter.version !== version ||
      !sameFilters(before.filters, after.filters) || before.candidates.length !== after.candidates.length) return
  for (const [index, { route, weight }] of before.candidates.entries()) {
    const next = after.candidates[index]
    if (weight !== next.weight || !sameFields.every(key => route[key] === next.route[key])) return
  }
  const a = before.route.routing, b = after.route.routing
  if (a?.allow_retry !== b?.allow_retry) return
  if (a && b) {
    const from = a.selector, to = b.selector
    if (from.id !== to.id || from.digest !== to.digest) return
    if (from.id !== 'routing-fixed' && from.version !== to.version) return
  }
  return { ...before, next: after.route, impact: review.impact, recovery: review.recovery }
}
