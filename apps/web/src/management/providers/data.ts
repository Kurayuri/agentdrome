import { useQuery } from '@tanstack/react-query'
import type { Provider } from '../../Accounts'
import type { Caller } from '../../callers/policy'
import type { Fields } from '../../contracts'
import { pinnedFilters, validStatus, type Status } from '../../proxy/routes'
import { useControl } from '../control'

export type App = 'codex' | 'agy'
export interface Account {
  id: string
  name: string
  revision: number
  status: string
  editable: boolean
  base_url?: string
  protocol?: string
}
export interface Directory {
  accounts: Account[]
  providers: Provider[]
}
export type SaveNotice = (message: string) => void
export const target = (p: Provider) => ({ app: p.app, id: p.id, revision: p.revision })
export const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/

// Discovery includes actions delegated for *any* scope. An Antigravity
// grant must not enable a Codex credential form, or vice versa.
export function useAccess(app: App) {
  const control = useControl()
  const { actions, scopes } = control
  function allowed(id: string, instance = 'default') {
    const action = actions.find(a => a.id === id && a.allowed)
    if (!action) return false
    return !scopes || !action.scoped || scopes.includes(action.permission) ||
      scopes.includes([action.permission, app, instance].join(':'))
  }
  return { ...control, allowed }
}

export function checkedProvider(p: Provider, app: string) {
  return p?.app === app && uuid.test(p.id) && uuid.test(p.account_id) && p.assigned === false &&
    p.custody === 'local' && [p.name, p.protocol, p.model, p.base_url].every(v => typeof v === 'string' && v) &&
    Number.isSafeInteger(p.revision) && p.revision > 0
}

// Never cache a credential, preview or one-use lease. Only public status
// responses belong here and the component drops them when changing target.
export function useRead<T>(id: string, input: Fields, check: (data: T) => boolean, active = true) {
  const { node, local, epoch, query, allowed } = useAccess(input.app === 'agy' ? 'agy' : 'codex')
  return useQuery({
    queryKey: ['management', local.id, node.id, id, input, epoch],
    queryFn: async ({ signal }) => {
      const data = await query<T>(id, input, signal)
      if (!check(data)) throw new Error('目标返回的数据不完整。')
      return data
    },
    gcTime: 0, staleTime: 0, retry: false, refetchOnWindowFocus: false, networkMode: 'always',
    enabled: active && allowed(id),
  })
}

export function useDirectory(app: App) {
  return useRead<Directory>('providers.directory', { app }, data =>
    Array.isArray(data?.accounts) && Array.isArray(data.providers) &&
    data.providers.every(p => checkedProvider(p, app)) && data.accounts.every(a =>
      uuid.test(a?.id) && typeof a.name === 'string' && typeof a.status === 'string' &&
      typeof a.editable === 'boolean' && Number.isSafeInteger(a.revision) &&
      (a.base_url === undefined || typeof a.base_url === 'string' && typeof a.protocol === 'string')))
}

export function useRoute(app: App) {
  return useRead<Status>('providers.status', { app }, value =>
    !!value && validStatus(value, app) && pinnedFilters(value.route) !== null &&
    (!value.route || uuid.test(value.route.generation ?? '')))
}

export function useCallers(app: App) {
  return useRead<{ callers: Caller[] }>('providers.callers', { app }, data =>
    Array.isArray(data?.callers) && data.callers.every(c =>
      typeof c?.caller === 'string' && typeof c.enabled === 'boolean' &&
      [c.revision, c.daily_budget, c.concurrency, c.used, c.remaining, c.active].every(Number.isSafeInteger) &&
      Array.isArray(c.models) && c.models.every(model => typeof model === 'string') &&
      Array.isArray(c.providers) && c.providers.every(p => uuid.test(p?.id) && Number.isSafeInteger(p.revision))))
}

export const protocols = (app: App) => app === 'agy' ? ['gemini'] : ['responses', 'chat', 'anthropic']
export const validModel = (s: string) => /^[A-Za-z0-9_:][A-Za-z0-9_:./-]{0,159}$/.test(s) &&
  !s.startsWith('sk-') && !s.includes('..') && !s.includes('//')

export function validAddress(value: string) {
  try {
    const url = new URL(value)
    return !url.username && !url.password && !url.search && !url.hash && !!url.hostname &&
      !/[?#]/.test(value) && value.length <= 2048 && (url.protocol === 'https:' ||
        url.protocol === 'http:' && ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname))
  } catch {
    return false
  }
}
