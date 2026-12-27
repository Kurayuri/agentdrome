import { useQuery } from '@tanstack/react-query'
import type { Fields, Suite } from '../../contracts'
import { useAccess } from '../useAccess'

export interface Capability {
  id: string
  version: number
  effect: string
  visibility: string
  scope: 'target' | 'application' | 'global'
  bindable: boolean
  default_bindable?: boolean
  inject?: string[]
}

export interface Plugin {
  id: string
  name: string
  version: string
  builtin: boolean
  package?: string | null
  source?: string
  execution?: string
  enabled: boolean
  status: string
  sha256: string | null
  previous?: { version: string; sha256: string }
  permissions: string[]
  requires: string[]
  grants: string[]
  missing_grants: string[]
  apps: string[]
  instances: string[]
  capabilities: Capability[]
}

export interface Binding {
  app: string
  instance: string
  plugin: string
  capability: string
}

interface Changes {
  proposed: string[]
  added?: string[]
  removed?: string[]
}

export interface PendingFile {
  id: string
  expires_at: number
  source: { kind: 'upload' | 'catalog' | 'package'; source?: string }
  sha256: string
  size: number
  offset: number
  complete: boolean
  inspected: boolean
  program?: {
    id: string
    version: string
    capabilities: Pick<Capability, 'id' | 'effect' | 'visibility'>[]
    permissions: Changes
    requires: Changes
    current_version?: string
    current_grants: string[]
    ready: boolean
    action: 'install' | 'upgrade'
    reason?: string | string[]
  }
}

export interface Inventory {
  generation?: number
  plugins: Plugin[]
  bindings: Binding[]
  pending: PendingFile[]
  suites: Suite[]
}

export function usePluginData<T>(action: string, input: Fields = {}) {
  const { local, node, epoch, allowed, query } = useAccess(typeof input.app === 'string' ? input.app : '')
  return useQuery({
    queryKey: ['management', local.id, node.id, action, epoch, input],
    enabled: allowed(action), staleTime: 0, gcTime: 0, retry: false,
    queryFn: ({ signal }) => query<T>(action, input, signal),
  })
}

export function names(values?: string[], fallback = '无') {
  return values?.length ? values.join('、') : fallback
}
