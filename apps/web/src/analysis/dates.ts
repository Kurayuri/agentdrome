/** The ledger uses epoch seconds and one explicit UTC offset for the entire query. */
export const day = 86400
export type Range = { from: number; to: number; utc_offset_minutes: number }
export type Scope = Range & Record<string, unknown>

export function offsetLabel(minutes: number) {
  const n = Math.abs(minutes)
  return (
    'UTC' +
    (minutes < 0 ? '−' : '+') +
    String(Math.floor(n / 60)).padStart(2, '0') +
    ':' +
    String(n % 60).padStart(2, '0')
  )
}

export function stamp(at: number | null | undefined, offset: number, dateOnly = false) {
  if (!Number.isFinite(at)) return '—'
  const d = new Date((Number(at) + offset * 60) * 1000)
  if (!Number.isFinite(+d)) return '—'
  return d
    .toISOString()
    .slice(0, dateOnly ? 10 : 19)
    .replace('T', ' ')
}

export function dateRange(start: string, end: string, offset: number): Range | null {
  if (!Number.isInteger(offset) || Math.abs(offset) > 840) return null
  const parse = (date: string) => Date.parse(date + 'T00:00:00Z') / 1000 - offset * 60
  const from = parse(start),
    to = parse(end) + day
  if (
    !(from >= 0 && from < to) ||
    stamp(from, offset, true) !== start ||
    stamp(to - day, offset, true) !== end
  )
    return null
  return { from, to, utc_offset_minutes: offset }
}

export function lastMonth(now = Date.now(), offset = -new Date(now).getTimezoneOffset()): Range {
  const to = (Math.floor((now / 1000 + offset * 60) / day) + 1) * day - offset * 60
  return { from: to - 30 * day, to, utc_offset_minutes: offset }
}

export function intersection(range: Range, bucket: { from: number; to: number }) {
  return { from: Math.max(bucket.from, range.from), to: Math.min(bucket.to, range.to) }
}

/** The date interval is preserved for the ledger. Bucketing belongs to analytics. */
export function ledgerInput({ utc_offset_minutes: _, ...scope }: Scope) {
  return scope
}
