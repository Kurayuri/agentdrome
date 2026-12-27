import { useQuery } from '@tanstack/react-query'
import type { Fields } from '../../contracts'
import { useControl } from '../control'

export interface Evidence {
  node: string
  app?: string
  generation: number
}

export interface List<T> extends Evidence {
  items: T[]
  has_more: boolean
  stamp?: string
}

export function granted(scopes: string[] | undefined, permission: string, app: string) {
  return !scopes || scopes.includes(permission) || scopes.includes(permission + ':' + app)
}

export function useLedger<T extends Evidence>(id: string, input: Fields) {
  const { node, local, scopes, query, allowed } = useControl()
  return useQuery({
    queryKey: ['management', local.id, node.id, id, input, scopes],
    enabled: allowed(id),
    queryFn: async ({ signal }) => {
      const data = await query<T>(id, input, signal)
      if (data?.node !== node.id || data.app !== input.app || !Number.isSafeInteger(data.generation))
        throw new Error('账本来源与目标不一致')
      if (id !== 'ledger.summary' && !('items' in data && Array.isArray(data.items)
        && 'has_more' in data && typeof data.has_more === 'boolean')) throw new Error('无法核对分页结果')
      return data
    },
    refetchOnWindowFocus: false, retry: false, gcTime: 0, staleTime: 0,
  })
}
