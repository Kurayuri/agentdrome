import { useQuery } from '@tanstack/react-query'
import { findAction, projectAction, record, type Action, type Fields } from '../contracts'
import { useDashboard, type Dashboard } from '../dashboard'

export type Target = 'codex' | 'agy'
export const labels = {
  mcp: 'MCP 服务',
  skill: '技能',
  prompt: '提示词',
  instance: '受管实例',
  provider: '供应商',
}
export type Kind = keyof typeof labels
export type Item = { kind: Kind; id: string; revision: number; enabled?: boolean }

export function operation(ctx: Dashboard, app: Target, id: string, effect: 'read' | 'write') {
  const { snapshot, actions, local } = ctx
  if (!snapshot.node.online || snapshot.node.id !== local.id || !snapshot.supports_expected_plugin) return
  const action = findAction(actions, id, app)
  if (
    !action ||
    action.app !== app ||
    action.capability.effect !== effect ||
    action.capability.visibility !== 'local' ||
    !projectAction(id) ||
    action.plugin !== id.split('.')[0]
  )
    return
  if (
    !snapshot.plugins.some(
      (p) => p.manifest.id === action.plugin && p.enabled && p.builtin && p.status === 'ready',
    )
  )
    return
  return action
}

export function useCatalog(app: Target) {
  const ctx = useDashboard()
  const node = ctx.local.id
  const read = (id: string) => operation(ctx, app, id, 'read')
  const write = (id: string) => operation(ctx, app, id, 'write')
  function open(action: Action | undefined, input: Fields, title?: string, editable = false) {
    if (action) ctx.launch({ action, input, title, fixed: !editable })
  }
  async function inspect(id: string, input: Fields, signal: AbortSignal) {
    const action = read(id)
    if (!action) throw new Error('本机未启用此检查。')
    const reply = await ctx.api.invoke(node, action, input, { localNode: node, signal })
    if (reply.status !== 'ok' || !record(reply.result) || reply.result.app !== app)
      throw new Error('结果与所选应用不一致，请核对本机插件。')
    return reply.result
  }
  return { node, app, read, write, open, inspect }
}
export type Catalog = ReturnType<typeof useCatalog>

export function useList<T>(catalog: Catalog, id: string, parse: (data: Fields) => T) {
  const supported = !!catalog.read(id)
  const query = useQuery({
    queryKey: ['project', catalog.node, catalog.app, id],
    enabled: supported,
    refetchOnWindowFocus: false,
    retry: false,
    gcTime: 0,
    queryFn: async ({ signal }) => parse(await catalog.inspect(id, {}, signal)),
  })
  return { ...query, supported }
}

export function objects(value: unknown) {
  if (!Array.isArray(value) || !value.every(record)) throw new Error('配置列表格式无效。')
  return value as Fields[]
}

export function id(value: unknown) {
  if (typeof value !== 'string' || !value || value.length > 160) throw new Error('配置标识无效。')
  return value
}

export function revision(value: unknown, minimum = 1) {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < minimum)
    throw new Error('无法核对版本。')
  return value
}

export const string = (value: unknown) => (typeof value === 'string' ? value : '')
export const digest = (value: unknown) =>
  typeof value === 'string' && /^[0-9a-f]{64}$/.test(value) ? value : ''
