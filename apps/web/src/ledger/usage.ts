import { findAction, type Action, type Fields, type Host, type Schema } from '../contracts'

export const instanceHint = '实例按记录中的标识精确匹配。managed_cli 表示受管 CLI，无法由此确认具名实例。'
export const instanceLabel = (value?: string) => value === 'managed_cli' ? '受管 CLI（具名实例未知）' : value

export function gatewayNote(role: Host['role']) {
  if (role === 'hub') return '此中心记录本机代理和经中心转发的用量。其他设备的本机代理用量留在各自账本。'
  if (role === 'node') return '此节点的本机代理用量留在此节点，未随会话上报中心。经中心转发的用量请在中心查看。'
  return '网关用量来自此设备的本机代理，仅保存在本机账本。'
}

// A v1 reader can predate the separate gateway ledger. Require an explicit
// channel contract and the result fields consumed by the selected view.
export function channels(field?: Schema) {
  return (
    field?.type === 'string' && Array.isArray(field.enum) &&
    field.enum.includes('sessions') && field.enum.includes('gateway')
  )
}

function returns(action: Action, fields: string[]) {
  const output = action.capability.output_schema
  const keys = output?.required
  return output?.type === 'object' && Array.isArray(keys) && fields.every((key) => keys.includes(key))
}

function reader(actions: Action[], id: string, fields: string[], visibility: 'public' | 'local' = 'public') {
  const action = findAction(actions, id)
  if (
    action?.capability.version === 1 &&
    action.capability.effect === 'read' &&
    action.capability.visibility === visibility &&
    returns(action, fields)
  ) return action
}

export function gatewayReader(actions: Action[], id: 'telemetry.summary' | 'telemetry.history') {
  const action = reader(actions, id, id === 'telemetry.history'
    ? ['records', 'has_more'] : ['requests', 'input', 'output', 'cost_usd', 'groups'])
  return action && channels(action.capability.input_schema.properties?.channel) ? action : undefined
}

// Never drop a filter, channel or offset to fit an older ledger. In particular
// an unqualified reprice request would operate on the sessions page.
export function accepts(action: Action, input: Fields) {
  const schema = action.capability.input_schema
  if (schema.required && (!Array.isArray(schema.required) || schema.required.some((k) => !Object.hasOwn(input, k))))
    return false
  return Object.entries(input).every(([key, value]) => {
    const field = schema.properties?.[key]
    if (!field || (field.enum && (!Array.isArray(field.enum) || !field.enum.some((v) => v === value)))) return false
    if (typeof value === 'number') return field.type === 'integer' &&
      value >= (field.minimum ?? -Infinity) && value <= (field.maximum ?? Infinity)
    return field.type === (Array.isArray(value) ? 'array' : typeof value)
  })
}

function localReprice(actions: Action[]) {
  const action = findAction(actions, 'telemetry.reprice')
  const quote = reader(actions, 'pricing.quote', ['records'])
  if (
    action?.capability.version === 1 &&
    action.capability.visibility === 'local' &&
    action.capability.effect === 'write' &&
    action.plugin === findAction(actions, 'telemetry.history')?.plugin &&
    returns(action, ['receipt', 'eligible', 'repriced', 'estimated_usd', 'skipped', 'unknown', 'changes', 'has_more']) &&
    quote && accepts(quote, { records: [] })
  ) return action
}

export function usageActions(actions: Action[], local: boolean) {
  const summary = gatewayReader(actions, 'telemetry.summary')
  const history = gatewayReader(actions, 'telemetry.history')
  return {
    gateway: !!summary && history?.plugin === summary.plugin,
    compare: reader(actions, 'telemetry.reconcile', ['counts', 'pairs', 'has_more']),
    exclude: local && reader(actions, 'telemetry.exclusions', ['items', 'has_more'], 'local'),
    reprice: local ? localReprice(actions) : undefined,
  }
}
