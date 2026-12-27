import { useQuery } from '@tanstack/react-query'
import { useControl } from '../control'
import { catalog, granted, type Instance, type List } from './types'

// Load just the caller's managed processes. A named grant cannot enumerate
// other instance IDs. Session metadata and resume requests stay off this cache.
export function useInstanceList(enabled = true) {
  const { node, local, scopes, allowed, query } = useControl()
  const broad = granted(scopes, 'instances.read')
  return useQuery({
    queryKey: ['management', local.id, node.id, 'instances', scopes],
    queryFn: async ({ signal }) => {
      if (broad) return catalog(await query<List>('instances.list', { app: 'codex' }, signal))
      const named = (scopes ?? []).filter(s => s.startsWith('instances.read:codex:'))
        .map(s => s.slice('instances.read:codex:'.length)).filter(id => /^[0-9a-f-]{36}$/.test(id))
      const instances: Instance[] = []
      for (const instance of named) {
        const result = catalog(await query<List>('instances.list', { app: 'codex', instance }, signal))
        instances.push(...result.instances.filter(row => row.id === instance))
      }
      return { instances, workspaces: [] }
    },
    enabled: enabled && allowed('instances.list'),
    staleTime: 0, gcTime: 0, retry: false, refetchOnWindowFocus: false,
    refetchInterval: data => !data.state.error && data.state.data?.instances.some(i => i.run?.running) ? 3500 : false,
  })
}
