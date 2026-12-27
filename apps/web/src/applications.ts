import type { Action } from './contracts'

/** Packaging choices describe Linux release files, never the active binding. */
const optionalNames = {
  claude: 'Claude Code',
  gemini: 'Gemini CLI',
  opencode: 'OpenCode',
  pi: 'Pi',
  grokbuild: 'Grok Build',
}
export const optionalCollectors = Object.entries(optionalNames).map(([app, name]) => ({
  app, name, id: 'usage-' + app,
}))
export const bundledCollector = 'extra-usage'

export function optionalCollector(app: string, plugin?: string) {
  const single = optionalCollectors.find((candidate) => candidate.app === app)
  if (!single) return
  if (plugin === single.id) return 'single'
  if (plugin === bundledCollector) return 'bundle'
}

/** Names are useful for uninstalled, historical applications. They grant no capability. */
const names = { codex: 'Codex', agy: 'Antigravity', ...optionalNames }
export const applicationIds = (actions: Action[]) =>
  [...new Set([...Object.keys(names), ...actions.map((a) => a.app).filter(Boolean)])]
export const appName = (id: string) => Object.hasOwn(names, id) ? names[id as keyof typeof names] : id
export const usageConflict = (conflicts: Action[][], app: string) =>
  conflicts.some((group) => group.some((a) =>
    a.app === app && a.instance === 'default' && a.capability.id === 'usage.collect'))

export function collectors(actions: Action[], app: string) {
  const scoped = actions.filter((a) => a.app === app && a.instance === 'default')
  const usage = scoped.find((a) => a.capability.id === 'usage.collect' && a.capability.effect === 'read')
  return {
    usage,
    optional: optionalCollector(app, usage?.plugin),
    nativeQuota: scoped.find((a) => a.capability.id === 'quota.collect' && a.capability.effect === 'refresh'),
  }
}

export const sessionLabels = {
  codex_session: 'Codex 会话',
  agy_session: 'Antigravity 会话',
  session_log: 'Claude Code 会话',
  gemini_session: 'Gemini CLI 会话',
  opencode_session: 'OpenCode 会话',
  pi_session: 'Pi 会话',
  grok_session: 'Grok Build 会话',
  proxy: '旧版代理记录',
  legacy: '旧版导入',
  daily_rollup: '旧版日汇总',
  retained_sessions: '会话与导入 · 压缩日汇总（UTC）',
}

export const sourceLabels = {
  ...sessionLabels,
  gateway: '网关实测',
  retained_gateway: '网关实测 · 压缩日汇总（UTC）',
}
export const sourceName = (id: string) =>
  Object.hasOwn(sourceLabels, id) ? sourceLabels[id as keyof typeof sourceLabels] : id

export const promptModel = (row: { app: string; source: string }) =>
  row.app === 'grokbuild' && row.source === 'grok_session'
