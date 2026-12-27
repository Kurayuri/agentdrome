import { keepPreviousData, useQuery } from '@tanstack/react-query'
import type { Fields } from '../../contracts'
import { useControl } from '../control'

export type Program = { id: string; generation: number; sha256: string | null }
export type Inventory = { active: Program; directories: Program[] }
export const programs: Record<string, string> = {
  litellm: 'LiteLLM 精确计价', pricing: '纯手工费率', 'price-rules': '模型规则计价', 'price-fallback': '基础价回退',
}
export const sources: Record<string, string> = { active: '当前目录', staged: '联网候选', previous: '上次目录', seed: '内置目录' }
export const columns = [
  ['input', '未缓存输入'], ['output', '输出'], ['cache_read', '缓存读取'], ['cache_write', '缓存写入'],
] as const
type Rates = Partial<Record<typeof columns[number][0], string | null>>
export type Table = Record<string, Rates>
export type Pattern = { kind: string; pattern: string; model: string }
export type Rules = Record<string, Record<string, string> | Pattern[]>
type Version = { version: string; source: string; models: number; warning?: string; error?: string }
export type Catalog = Version & {
  staged?: Version; previous?: Version; rates: Table; settings: Rules
  support?: { requested: string; model: string; rule?: string; catalog_match: boolean; manual_override: boolean }
  prices?: { provider?: string; fast?: string; prices?: Record<string, Record<string, (string | null)[]>> }
}
export type Quote = {
  cost_usd: string | null; cost_kind: string; model: string
  quote?: {
    model: string; version: string; catalog: string; rule?: string; reason?: string
    tier_multiplier: string; provider_multiplier: string; tier_source?: string; multiplier_source?: string
    rates?: Rates; components?: Rates
  }
}

// Never reuse a previous form's result for a changed target or input.
export function useReport<T>(id: string, input: Fields = {}, enabled = true) {
  const { local, node, query, epoch, allowed } = useControl()
  return useQuery({
    queryKey: ['management', local.id, node.id, id, input, epoch],
    queryFn: ({ signal }) => query<T>(id, input, signal),
    enabled: allowed(id) && enabled, retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false,
    placeholderData: id === 'pricing.view' ? keepPreviousData : undefined,
  })
}

export const optional = (text: string) => text.trim() || undefined

export function splitKey(key: string) {
  let model = ''
  for (let i = 0; i < key.length; i++) {
    if (key[i] !== '@') model += key[i]
    else if (key[i + 1] === '@') {
      model += '@'
      i++
    } else return { model, tier: key.slice(i + 1) }
  }
  return { model, tier: '' }
}
