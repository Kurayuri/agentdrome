export const families = {
  accounts: '账号库',
  managed: 'v1 启动定义库',
  providers: '供应商目录',
  pricing: '价格库',
  telemetry: '用量账本',
  sync: '同步队列',
}

export interface Candidate {
  id: string
  name: string
  version: string
  builtin: boolean
  enabled: boolean
  sha256: string | null
  selectable: boolean
  missing_required_grants: string[]
  missing_grants: string[]
}

export interface Store {
  id: keyof typeof families
  app: 'codex' | 'agy' | null
  source: Candidate | null
  supported: boolean
  choices: Candidate[]
}

export type Snapshot = {
  from: string
  to: string
  records: number
  destination_records: number
  source_snapshot: string
  destination_snapshot: string
  source_summary: Record<string, number | boolean>
  destination_summary: Record<string, number | boolean>
  overwrite_required: boolean
  reauthorization_required?: boolean
  all_instances?: boolean
  source_stays_enabled?: boolean
  unavailable_after_switch: string[]
  missing_required_grants: string[]
  missing_grants: string[]
  schema_compatible: boolean
  incompatible: string[]
  group: string[]
  plan_sha256: string
  impact?: unknown
}

export interface Receipt extends Snapshot {
  store: string
  active_owner: string
  verified_records: number
  readback_verified: boolean
}

export const keyOf = (store: Store) => store.app ? store.id + '/' + store.app : store.id

export function title(store: Store) {
  return families[store.id] + (store.app ? store.app === 'codex' ? ' · Codex' : ' · Antigravity' : '')
}
