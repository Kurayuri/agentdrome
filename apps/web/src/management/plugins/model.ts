import { useQuery } from '@tanstack/react-query'
import type { Fields } from '../../contracts'
import { useControl } from '../control'

export interface Capability {
  id: string
  effect: string
  visibility: string
  scope: 'target' | 'application' | 'global'
  bindable: boolean
}

export interface Plugin {
  id: string
  name: string
  version: string
  builtin: boolean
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

export interface Suite {
  id: string
  name: string
  version: string
  installed_version?: string
  members: {
    app: string
    recommended: string
    optional: boolean
    capability: string
    selected?: string
    shared_by: string[]
    included: boolean
    explicit: boolean
    missing_grants?: string[]
  }[]
}

interface Changes {
  proposed: string[]
  added?: string[]
  removed?: string[]
}

export interface PendingFile {
  id: string
  expires_at: number
  source: { kind: 'upload' | 'catalog'; source?: string }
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
  plugins: Plugin[]
  bindings: Binding[]
  pending: PendingFile[]
  suites: Suite[]
}

export function usePluginData<T>(action: string, input: Fields = {}) {
  const { local, node, epoch, allowed, query } = useControl()
  return useQuery({
    queryKey: ['management', local.id, node.id, action, epoch, input],
    enabled: allowed(action), staleTime: 0, gcTime: 0, retry: false,
    queryFn: ({ signal }) => query<T>(action, input, signal),
  })
}

export function names(values?: string[], fallback = '无') {
  return values?.length ? values.join('、') : fallback
}
