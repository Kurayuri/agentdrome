import { findAction, record, type Action, type Fields } from '../contracts'

const totals =
  'requests input output cache_read cache_write cost_usd recorded_usd estimated_usd unknown_requests unknown_token_requests'.split(
    ' ',
  )
const target =
  'node app provider target_v2.id target_v2.revision target_v2.account_ref target_v2.provider_ref target_v2.plan target_v2.pool_ref'.split(
    ' ',
  )
const stats = ['total', 'daily', 'details'].flatMap((name) => totals.map((field) => name + '.' + field))
for (const field of [
  'requests',
  'prompt_model_groups',
  'failed',
  'known_status',
  'failure_rate',
  'status_coverage',
  'latency_ms.average',
  'first_token_ms.average',
  'interval_ms.average',
]) {
  stats.push('performance.' + field)
}
const quota = { root: ['has_more'], observations: [...target, 'at', 'status'] }

// These named contracts and scalar paths have been reviewed for automatic reads.
// A plugin may lay out these values, never provide code, arguments, URLs or a target.
const datasets = {
  'telemetry.summary': {
    root: [...totals, 'prompt_model_groups'],
    groups: [...totals, 'node', 'app', 'model'],
    mapped_accounts: [...totals, 'alias'],
  },
  'telemetry.history': {
    root: ['has_more'],
    records: [
      ...totals,
      'node',
      'app',
      'id',
      'at',
      'end',
      'provider',
      'source',
      'model',
      'cost_kind',
      'tier',
      'tier_source',
      'effort',
      'account_alias',
      'latency_ms',
      'first_token_ms',
      'status_code',
      'metadata_v2.outcome',
      'metadata_v2.tokens_known',
    ],
  },
  'telemetry.quota': quota,
  'telemetry.quota_status': {
    root: ['total', 'has_more', 'pools', 'measured_pools'],
    items: [...target, 'status', 'at', 'last_success_at'],
    balances: ['key', 'unit', 'reset_at', 'pools', 'remaining'],
  },
  'analysis.usage': {
    root: [...stats, 'group_count', 'granularity', 'group_by'],
    trend: [...stats, 'from', 'to'],
    groups: [...stats, 'label'],
  },
  'analysis.quota': {
    root: ['series_count', 'failed_observations'],
    series: [
      ...target,
      'key',
      'label',
      'unit',
      'point_count',
      'current.last_percent',
      'current.exhausted_at',
      'current.reason',
      'previous.last_percent',
    ],
  },
}

export type QueryName = keyof typeof datasets
type Field = { path: string; label: string; format: string }
export type Section = {
  type: 'cards' | 'chart' | 'table' | 'detail'
  title: string
  rows: string
  fields: Field[]
}
export interface View {
  key: string
  title: string
  plugin: string
  query?: QueryName
  reason?: string
  sections: Section[]
}
const text = (v: unknown): v is string =>
  typeof v === 'string' && v.trim().length > 0 && v.length <= 80 && !/[\p{Cc}\p{Cf}]/u.test(v)
const publicRead = (action: Action | undefined) =>
  !action?.app &&
  action?.instance === 'default' &&
  action.capability.effect === 'read' &&
  action.capability.visibility === 'public' &&
  action.capability.version === 1
export const reviewed = (actions: Action[], id: QueryName) => publicRead(findAction(actions, id))

function parseSection(data: unknown, query: QueryName): Section | undefined {
  if (
    !record(data) ||
    !text(data.title) ||
    !Array.isArray(data.fields) ||
    !data.fields.length ||
    data.fields.length > 12
  )
    return
  const rows = data.rows ?? 'root'
  const schema: Record<string, string[]> = datasets[query]
  if (!text(rows) || !Object.hasOwn(schema, rows)) return
  const fields: Field[] = []
  for (const f of data.fields) {
    if (!record(f) || !text(f.label) || !text(f.path) || !schema[rows].includes(f.path)) return
    const format = f.format ?? 'text'
    if (!text(format) || !['text', 'time', 'usd', 'number'].includes(format)) return
    fields.push({ label: f.label, path: f.path, format })
  }
  let type: Section['type'] = 'table'
  if (data.type === 'cards' || data.type === 'detail' || (data.type === 'chart' && fields.length === 2))
    type = data.type
  return { title: data.title, type, rows, fields }
}

function parseView(data: Fields, actions: Action[]): Pick<View, 'sections' | 'reason' | 'query'> {
  if (!text(data.query) || !Object.hasOwn(datasets, data.query)) {
    return { sections: [], reason: '此查询未获控制台自动读取许可。' }
  }
  const query = data.query as QueryName
  if (!reviewed(actions, query)) {
    return { sections: [], reason: '缺少可用的公开只读查询 ' + query + ' v1。请检查插件与绑定。' }
  }
  if (Array.isArray(data.components) && data.components.length && data.components.length <= 8) {
    const sections = data.components.map((c) => parseSection(c, query))
    if (sections.every((c) => c !== undefined)) return { query, sections }
  }
  return { sections: [], reason: '组件、数据集或字段不符合受支持的视图格式。' }
}

export function views(actions: Action[]) {
  const result = new Map<string, View>()
  for (const action of actions) {
    if (!publicRead(action)) continue
    const layout = action.capability.output_schema?.['x-presentation']
    if (!record(layout) || layout.version !== 1 || !Array.isArray(layout.views) || layout.views.length > 16)
      continue
    for (const data of layout.views) {
      if (
        !record(data) ||
        data.placement !== 'analysis' ||
        !text(data.title) ||
        !text(data.id) ||
        !/^[a-zA-Z0-9._-]+$/.test(data.id)
      )
        continue
      const key = JSON.stringify([action.plugin, action.capability.id, data.id])
      if (!result.has(key))
        result.set(key, { key, plugin: action.plugin, title: data.title, ...parseView(data, actions) })
    }
  }
  return Array.from(result.values())
}

export function valueAt(row: Fields, path: string) {
  let value: unknown = row
  for (const key of path.split('.')) {
    if (!record(value) || !Object.hasOwn(value, key)) return null
    value = value[key]
  }
  switch (typeof value) {
    case 'number':
      return Number.isFinite(value) ? value : null
    case 'string':
      return value.slice(0, 500)
    case 'boolean':
      return value
    default:
      return null
  }
}
