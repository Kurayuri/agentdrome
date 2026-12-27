import { record } from '../../contracts'
import type { Binding, Capability, Plugin } from './model'
import { validResolution, type Lookup, type Resolution } from './resolution'

export const types = {
  builtin: '静态内置', bundled: '随包程序', external: '外部程序', cordis: 'Cordis 组件',
}
export const execution = { idle: '空闲', running: '运行中', draining: '等待调用结束', disposed: '已释放' }
export const availability = { ready: '依赖已就绪', waiting: '等待依赖', failed: '不可用' }
export const distribution = (plugin: Plugin) =>
  plugin.builtin || plugin.execution === 'builtin' || plugin.source === 'distribution'

export function implementation(plugin: Plugin) {
  if (plugin.execution === 'builtin') return 'builtin'
  if (plugin.execution === 'cordis') return 'cordis'
  return distribution(plugin) ? 'bundled' : 'external'
}

export function origin(plugin: Plugin) {
  const name = types[implementation(plugin)]
  switch (plugin.execution) {
    case 'builtin': return name
    case 'cordis': return name + ' · Node.js'
    case 'process_v1': return name + ' · 进程 v1'
    default: return name + ' · 未声明运行时'
  }
}

interface ServiceState {
  plugin: string
  intent: 'enabled' | 'disabled'
  availability: keyof typeof availability | null
  execution: keyof typeof execution
  active: number
  generation: number
}
export type ServiceReport = Resolution & { state: ServiceState | null; binding: Binding | null }

export const count = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0

// The activation generation belongs to a service. The registry generation
// belongs to the entire target and can advance independently.
export function validService(value: unknown, node: string, target: Lookup): value is ServiceReport {
  if (!record(value)) return false
  const { binding, state } = value
  if (!validResolution(value, node, target)) return false
  const { via, owner, selected } = value
  if (binding !== null && (!record(binding) || binding.plugin !== owner || typeof binding.capability !== 'string' ||
      (binding.app !== '' && binding.app !== target.app) ||
      (binding.instance !== '' && binding.instance !== target.instance))) return false
  if ((via === 'binding') !== !!binding) return false
  if (state === null) return selected === null && owner === null
  return record(state) && typeof state.plugin === 'string' &&
    (!selected || state.plugin === selected) && (!owner || state.plugin === owner) &&
    (state.intent === 'enabled' || state.intent === 'disabled') &&
    (state.availability === null || typeof state.availability === 'string' && Object.hasOwn(availability, state.availability)) &&
    typeof state.execution === 'string' && Object.hasOwn(execution, state.execution) &&
    count(state.active) && count(state.generation)
}

export function bindingAction(cap: Capability, target: Lookup, plugin: string) {
  const capability = target.capability
  if (cap.scope === 'global')
    return { action: 'plugins.global_bind', input: { capability, plugin, app: '', instance: '' } }
  const app = target.app
  if (cap.scope === 'application')
    return { action: 'plugins.bind_application', input: { capability, plugin, app, instance: 'default' } }
  return { action: 'plugins.bind', input: { capability, plugin, app, instance: target.instance } }
}
