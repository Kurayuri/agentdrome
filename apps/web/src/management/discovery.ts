import { queryOptions } from '@tanstack/react-query'
import { ApiError, type Api } from '../api'
import type { Fields } from '../contracts'
import type { Action } from './control'

interface Discovery {
  actions: Action[]
  host_version: string
  maintenance?: boolean
  observed_at: number
  delegation: { scopes: string[]; revision: number } | null
}

// Shared by the management dialog and the active node's navigation. A query
// may outlive one observer, so don't capture any component's mounted flag.
export async function managementRequest<T>(api: Api, node: string, command: Fields, signal?: AbortSignal) {
  const response = await api.management<Fields>({ node, version: 1, command }, signal)
  if (response.node !== node || response.version !== 1)
    throw new ApiError('目标节点已变化。', 'identity_mismatch')
  return response as T
}

export function discoveryOptions(api: Api, node: string) {
  return queryOptions({
    queryKey: ['management', node],
    queryFn: async ({ signal }) => {
      const response = await managementRequest<Discovery>(api, node, { type: 'discover' }, signal)
      if (!Array.isArray(response.actions) || !response.actions.every(a =>
        a && typeof a.id === 'string' && typeof a.title === 'string' && typeof a.permission === 'string' &&
        a.version === 1 && typeof a.allowed === 'boolean' &&
        ['read', 'change', 'sensitive_read', 'privileged'].includes(a.risk))) {
        throw new ApiError('目标返回了不兼容的操作清单。', 'unsupported')
      }
      return response
    },
    retry: false, staleTime: 0, refetchOnWindowFocus: false, refetchInterval: 30_000,
  })
}
