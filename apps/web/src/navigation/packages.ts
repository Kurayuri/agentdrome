import { useId, useLayoutEffect, useMemo, useState } from 'react'
import { flushSync } from 'react-dom'
import { useQuery } from '@tanstack/react-query'
import { ApiError } from '../api'
import { record, type Fields, type Snapshot } from '../contracts'
import type { PackagePage } from '../custom-views/package/PackageFrame'
import { useDashboard } from '../dashboard'
import type { Action } from '../management/control'
import { discoveryOptions, managementRequest } from '../management/discovery'
import { identifier, plainLabel, type Page } from './catalog'

export type Entry = Omit<PackagePage, 'html' | 'sha256'> & { sha256: string | null }
const none: Page[] = []

function allowed(actions: Action[], id: string) {
  const write = id === 'plugins.page_write'
  const found = actions.filter(action => action.id === id)
  return found.length === 1 && found[0].allowed && found[0].version === 1 &&
    found[0].permission === (write ? id : 'plugins.pages') &&
    found[0].risk === (write ? 'privileged' : 'read')
}

function revision(value: unknown): value is string {
  return typeof value === 'string' && /^[A-Za-z0-9._-]{1,128}$/.test(value)
}

export function target({ plugin, capability, app, instance, generation, epoch }: Entry) {
  return { plugin, capability, app, instance, generation, epoch }
}

// A deep link only selects a current entry. Never derive an operation, its
// target, or authority from URL segments, persisted positions or an iframe.
export function packagePages(snapshot: Snapshot, actions: Action[], value: unknown): Page[] {
  if (!record(value) || value.node !== snapshot.node.id || !snapshot.node.online ||
      !allowed(actions, 'plugins.pages') || !revision(value.epoch) ||
      !Array.isArray(value.entries) || value.entries.length > 512) return none
  const owners = new Map(snapshot.plugins.map(plugin => [plugin.manifest.id, plugin]))
  const links = new Map<string, Page>()
  const read = allowed(actions, 'plugins.page_read')
  const write = allowed(actions, 'plugins.page_write')
  const isolated = allowed(actions, 'plugins.page')
  for (const raw of value.entries) {
    if (!record(raw)) continue
    const { plugin, capability, app, instance, generation, title, effect, queries, sha256 } = raw
    if (!identifier(plugin) || !identifier(capability) || (app !== '' && !identifier(app)) ||
        !identifier(instance) || !revision(generation) || !plainLabel(title) ||
        (effect !== 'read' && effect !== 'write' && effect !== 'refresh') ||
        (effect === 'read' ? !read : !write) || !Array.isArray(queries) || queries.length > 16 ||
        !queries.every(identifier) || new Set(queries).size !== queries.length ||
        (sha256 === null && queries.length)) continue
    if (sha256 !== null && (!isolated || typeof sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(sha256))) continue
    const owner = owners.get(plugin)
    if (!owner?.enabled || owner.status !== 'ready' || !identifier(owner.package_id) ||
        owner.manifest.protocol !== 1) continue
    const publicRead = (id: string) => owner.manifest.capabilities.some(cap =>
      cap.id === id && cap.version === 1 && cap.visibility === 'public' && cap.effect === 'read')
    if (!owner.manifest.capabilities.some(cap =>
      cap.id === capability && cap.version === 1 && cap.visibility === 'public' && cap.effect === effect) ||
      (queries.length && (!read || !queries.every(publicRead)))) continue
    const id = ['pkg', owner.package_id, plugin, capability, app || '_', instance].join('/')
    if (links.has(id)) return none
    const label = app || instance !== 'default' ? [title, app, instance].filter(Boolean).join(' · ') : title
    const entry: Entry = { node: value.node, epoch: value.epoch, plugin, capability, app, instance,
      generation, title, effect, queries, sha256 }
    links.set(id, { id, group: 'extensions', label, title, icon: 'package', order: 100 + links.size,
      contribution: { plugin, actions: [], packageEntry: entry } })
  }
  return [...links.values()]
}

function visible() {
  // A loopback-only machine can reach its own host while the browser
  // reports navigator.onLine === false. Require an actual directory reply.
  return !document.hidden
}

// Hidden documents can be frozen before an ordinary state update commits.
// Drop the frame, form and review synchronously, then require a fresh directory
// receipt on return. Never invalidate other pages or replay a user's query.
function usePageSession(active: boolean) {
  const id = useId()
  const [session, update] = useState(() => ({ open: visible(), revision: 0 }))
  useLayoutEffect(() => {
    if (!active) return
    function change(open: boolean) {
      update(old => open === old.open ? old : { open, revision: old.revision + 1 })
    }
    const close = () => flushSync(() => change(false))
    const check = () => visible() ? change(true) : close()
    change(visible())
    document.addEventListener('visibilitychange', check)
    window.addEventListener('offline', close)
    window.addEventListener('online', check)
    window.addEventListener('pagehide', close)
    window.addEventListener('pageshow', check)
    return () => {
      document.removeEventListener('visibilitychange', check)
      window.removeEventListener('offline', close)
      window.removeEventListener('online', check)
      window.removeEventListener('pagehide', close)
      window.removeEventListener('pageshow', check)
    }
  }, [active])
  return active && session.open && visible() ? id + '/' + session.revision : undefined
}

export function usePackagePages() {
  const { api, snapshot, openManagement } = useDashboard()
  const node = snapshot.node.id
  const session = usePageSession(!!openManagement && snapshot.node.online &&
    snapshot.plugins.some(p => p.enabled && p.package_id))
  const enabled = !!session
  const discovery = useQuery({ ...discoveryOptions(api, node), enabled })
  const policy = enabled && discovery.isSuccess && !discovery.data.maintenance &&
    allowed(discovery.data.actions, 'plugins.pages') ? discovery.data : undefined
  // Page generations include the registry revision, even when a rollback
  // keeps the exact public manifests. Older hosts still expose service data.
  const registry = Number.isSafeInteger(snapshot.registry_generation) ? snapshot.registry_generation : undefined
  const services = policy && snapshot.plugins.map(p => [p.manifest.id, p.manifest.version,
    p.package_id, p.enabled, p.status, p.grants, p.missing_grants])
  const pages = useQuery({
    queryKey: ['management', node, 'pages', session, policy?.delegation?.revision,
      registry, services, policy && snapshot.bindings],
    enabled: !!policy,
    queryFn: async ({ signal }) => {
      const { result } = await managementRequest<{ result: Fields }>(api, node,
        { type: 'query', action: 'plugins.pages', input: {} }, signal)
      if (!record(result) || result.node !== node) throw new ApiError('目标节点已变化。', 'identity_mismatch')
      return result
    },
    retry: false, staleTime: 0, gcTime: 0,
    // The registry can precede the worker's ready acknowledgement. Only
    // re-read the directory, without repeating a page action or submission.
    refetchInterval: ({ state }) => {
      if (!state.error && state.dataUpdateCount === 1) return 1_500
      if (!state.error && state.dataUpdateCount === 2) return 3_000
      return 15_000
    },
  })
  const entries = useMemo(() => policy && pages.isSuccess ? packagePages(snapshot, policy.actions, pages.data) : none,
    [snapshot, policy, pages.isSuccess, pages.data])
  const diagnose = !!policy && pages.isSuccess && ['plugins.list', 'plugins.resolve'].every(id =>
    policy.actions.some(a => a.id === id && a.allowed && a.risk === 'read' && a.permission === 'plugins.read'))
  return { entries, diagnose }
}
