export type Mode = 'interactive' | 'background'

export interface Account {
  id: string
  name: string
  revision: number
  bound: boolean
  selected: boolean
}

export interface Run {
  id: string
  pid: number
  running: boolean
  busy: boolean
  proxy: boolean
  model: string | null
  turns: number
  started_at: number
  stopped_at: number | null
  exit_code: number | null
  signal: number | null
  reason: string | null
}

export interface Instance {
  id: string
  name: string
  app: 'codex'
  workspace: string
  mode: Mode
  account_id: string
  account_revision: number
  model: string | null
  run: Run | null
}

export interface List {
  instances: Instance[]
  workspaces: string[]
}

export function granted(scopes: string[] | undefined, permission: string, instance = 'default') {
  return !scopes || scopes.includes(permission) || scopes.includes(permission + ':codex:' + instance)
}

export const target = (item: Instance) => ({
  app: item.app,
  instance: item.id,
  run: item.run?.id,
})

const id = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

export function catalog(value: List) {
  if (!Array.isArray(value?.workspaces) || !value.workspaces.every(w => typeof w === 'string')
    || !Array.isArray(value.instances) || !value.instances.every(i =>
      i.app === 'codex' && id.test(i.id) && id.test(i.account_id) && typeof i.name === 'string'
      && typeof i.workspace === 'string' && ['interactive', 'background'].includes(i.mode)
      && (!i.run || (id.test(i.run.id) && typeof i.run.running === 'boolean' && Number.isSafeInteger(i.run.pid))))) {
    throw new Error('目标返回的实例信息不完整。')
  }
  return value
}
