import type { Fields } from '../../../contracts'
import { servers, templates } from '../../../projects/Inventory'
import { useAccess, useReport, type App } from '../shared'

export { servers, templates }
export type Server = ReturnType<typeof servers>[number]
export type Template = ReturnType<typeof templates>['items'][number]

export const status: Record<string, string> = {
  matched: '与客户端一致', enabled: '已启用', disabled: '未启用', absent: '未同步',
  unsafe_file: '客户端文件权限不安全', pending_sync: '上次发布待复核', home_changed: '目录身份已变更',
  unmanaged: '与未托管条目同名', modified: '已被手动修改', missing: '受管内容缺失',
  invalid_config: '配置格式错误', unavailable: '目录不可用', outdated: '有新版本',
  conflict: '存在同名内容', blocked: '未通过核对', ready: '等待应用', applied: '已应用',
  rolled_back: '已回退', reviewed: '已复核', superseded: '已被覆盖', selected: '已选择',
}

export function useParsed<T>(app: App, action: string, parse: (row: Fields) => T, input: Fields = {}, enabled = true) {
  const result = useReport<Fields>(app, action, input, enabled)
  try {
    return { data: result?.data && parse(result.data), failed: result?.failed }
  } catch {
    return { data: undefined, failed: true }
  }
}

export function useShared(app: App) {
  const { scopes } = useAccess(app)
  return !scopes || scopes.includes('projects.shared') ||
    ['codex','agy'].every(name => scopes.includes('projects.shared:' + name))
}
