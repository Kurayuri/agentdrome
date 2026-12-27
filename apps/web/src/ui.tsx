import { Children, cloneElement, isValidElement, type ReactNode } from 'react'
import * as Dialog from '@radix-ui/react-dialog'
import { AlertTriangle, Box, Inbox, LoaderCircle, Terminal, X, type LucideIcon } from 'lucide-react'
import { appName } from './contracts'

export const number = (value?: number) => (value == null ? '—' : value.toLocaleString('zh-CN'))
export function time(at?: number, full = true) {
  if (!at) return '—'
  return new Date(at * 1000).toLocaleString('zh-CN', {
    month: full ? '2-digit' : undefined,
    day: full ? '2-digit' : undefined,
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  })
}

const labels: Record<string, string> = {
  mcp: 'MCP 服务',
  skill: '技能',
  prompt: '提示词',
  provider: '供应商',
  instance: '实例',
  default_client: '默认客户端',
  user: '当前用户',
  none: '关闭',
  credit_grants: '信用额度（Credit Grants 兼容）',
  deepseek: '余额（DeepSeek 兼容）',
  balance: '第三方余额',
  auth_expired: '授权过期',
  rate_limited: '请求受限',
  timeout: '查询超时',
  binding_missing: '缺少绑定',
  binding_changed: '绑定已变化',
  login_mismatch: '登录状态不一致',
  current_login: '默认客户端',
  hub_only: '仅中心可查',
  unverified: '未能核实',
  invalid_response: '响应无效',
  response_too_large: '模型目录超出限制',
  upstream_error: '上游异常',
  backoff: '等待重试',
  staged: '等待入账',
  replayed: '已补记历史',
  deferred: '已延后',
  'collection.configure': '调整定时采集',
  'session.remember': '记住浏览器登录',
  'session.revoke': '撤销浏览器登录',
  'plugin.suite': '调整套件',
  'plugin.upgrade': '更新独立插件',
  'plugin.rollback': '回退独立插件',
  'plugin.authorize': '调整插件授权',
  'plugin.enable': '启用插件',
  'plugin.disable': '停用插件',
  'plugin.install': '安装插件',
  'plugin.uninstall': '卸载插件',
  'plugin.bind': '绑定能力',
  'plugin.unbind': '解除绑定',
  'plugin.replace': '迁移插件状态',
  sessions: '本地会话与导入',
  gateway: '网关实测',
  retained_sessions: '会话与导入 · 压缩日汇总（UTC）',
  retained_gateway: '网关实测 · 压缩日汇总（UTC）',
  quota_unavailable: '未能获取配额',
  upgrade_hub: '中心账本暂不支持新版记录，批次已保留。请先升级中心',
  hub_conflict: '中心账本存在冲突，原批次已保留',
  unconfirmed: '中心回执不完整，稍后重试',
  quota_ingest_failed: '配额写入失败',
  usage_unavailable: '未能获取用量',
  binding_review_required: '采集器已变化，请在插件页预演并绑定后继续',
  usage_compare_unavailable: '请恢复本机账本的 telemetry.compare 能力和同步授权。已保留原进度，避免将历史用量发往新中心',
  usage_compare_failed: '核对账本失败，已保留原扫描进度',
  usage_collect_or_price_failed: '用量采集或计价失败',
  selected: '配置选择，未经客户端核实',
  cancelled: '已取消',
  incomplete: '响应未完成',
  tokens_unknown: '响应缺少计量',
  tier_unpriced: '没有对应档位的价格',
  model_unpriced: '没有对应模型的价格',
  component_unpriced: '缺少分项费率',
  amount_unrepresentable: '金额超出精确表示范围',
  context_overflow: '上下文计数溢出',
  aggregate_context_unknown: '逐轮汇总不足以核实单次请求的上下文计价门槛',
  request: '请求参数',
  response: '服务响应',
  usage_collect_failed: '用量采集失败',
  usage_ingest_failed: '用量写入失败',
  usage_ingest_conflict: '用量记录冲突，已保留批次，请核对账本',
  quota_ingest_conflict: '配额记录冲突，已保留批次，请核对账本',
  installed: '已安装',
  dry_run: '试运行',
  unsupported: '不支持',
  partial: '部分完成',
  conflict: '目标已变化',
  cli: 'CLI',
  running: '运行中',
  stopped: '已停止',
  unavailable: '不可用',
  unknown: '未知',
  unhealthy: '异常',
  signed_out: '未登录',
  authenticated: '已登录',
  ready: '就绪',
  login_required: '待登录',
  action_required: '待操作',
  online: '在线',
  offline: '离线',
  disabled: '已停用',
  pending: '等待中',
  failed: '失败',
  error: '错误',
  ok: '成功',
  success: '成功',
  verified: '已验证',
  confirmed: '已确认',
  preview: '预览',
  denied: '已拒绝',
  read: '读取',
  write: '写入',
  refresh: '刷新',
  active: '生效中',
  enabled: '已启用',
  expired: '已过期',
  started: '开始执行',
  completed: '已完成',
  agy: 'Antigravity',
  codex: 'Codex',
  responses: 'Responses',
  chat: 'Chat Completions',
  anthropic: 'Anthropic Messages',
  gemini: 'Gemini',
  standalone: '单机',
  local: '本机',
  hub: '中心',
  api_key: 'API Key',
  native: '原生登录',
  default: '默认',
  desktop: '桌面端',
  daemon: '守护进程',
  new_threads: '仅新会话',
  managed_cli: '受管 CLI',
  configured: '配置就绪',
  invalid_settings: '请复核目录或参数',
  manual: '手动选择',
  advice: '仅供参考',
  unmeasured: '暂无可用读数',
  stale: '样本已过期',
  last_query_failed: '上次查询失败',
  below_threshold: '低于阈值',
  exhausted: '额度耗尽',
  'account.list': '账号目录',
  expiring: '即将到期',
  grant: '授权',
  revoke: '撤权',
  renew: '调整期限',
  chatgpt: 'ChatGPT',
  external: '外部授权',
  custom_provider: '自定义供应商',
  inactive_file_slot_only: '只在非活动槽位发现登录记录。',
  hub_auth_unverified: '未能核实 Hub 登录状态。',
  cli_hub_disagree: 'CLI 与 Hub 的登录状态不同。',
  desktop_session_unverified: '未核实桌面端会话，当前展示的是其他来源的登录状态。',
  daemon_account_unverified: '未核实守护进程的登录状态。',
  system_keyring_may_be_shared: '原生登录可能共用系统密钥环。',
  file_runtime_account_mismatch: '本机文件和运行中进程的账号不一致。',
  cli_session_unverified: '未核实 CLI 会话状态。',
  local_metadata: '本机记录',
  recorded: '已记录',
  estimate: '估算',
  true: '是',
  false: '否',
}
export const translate = (value: string) => (Object.hasOwn(labels, value) ? labels[value] : value)
export function Badge({ status }: { status: string }) {
  const tone = [
    'running',
    'ready',
    'authenticated',
    'online',
    'ok',
    'success',
    'verified',
    'active',
    'enabled',
    'confirmed',
  ].includes(status)
    ? 'good'
    : [
          'failed',
          'unhealthy',
          'error',
          'denied',
          'expired',
          'auth_expired',
          'invalid_response',
          'upstream_error',
        ].includes(status)
      ? 'bad'
      : [
            'pending',
            'partial',
            'login_required',
            'login_mismatch',
            'action_required',
            'refresh',
            'write',
            'unknown',
            'rate_limited',
            'timeout',
            'unverified',
            'binding_changed',
            'binding_missing',
          ].includes(status)
        ? 'wait'
        : 'mute'
  return (
    <span className={'badge ' + tone}>
      <i />
      {translate(status)}
    </span>
  )
}

export function Brand() {
  return (
    <span className="brand">
      <img src="/mark.svg" alt="" width="34" height="34" />
      Agentdrome
    </span>
  )
}

export function AgentName({ app, detail }: { app: string; detail?: ReactNode }) {
  return (
    <div className="flex items-center gap-3">
      <span className={'app-icon ' + (app === 'agy' ? 'agy' : app === 'codex' ? 'codex' : '')}>
        {app === 'agy' ? (
          <svg viewBox="0 0 24 24" width="21" height="21" fill="none" aria-hidden="true">
            <path
              d="M3 19C8 18 7 5 12 5s4 13 9 14"
              stroke="currentColor"
              strokeWidth="3.6"
              strokeLinecap="round"
            />
          </svg>
        ) : (
          <Terminal size={18} />
        )}
      </span>
      <span className="stack">
        <strong>{appName(app) || '通用'}</strong>
        {detail && <small>{detail}</small>}
      </span>
    </div>
  )
}

export function Panel({
  title,
  label,
  extra,
  children,
  className = '',
}: {
  title: ReactNode
  label?: string
  extra?: ReactNode
  children: ReactNode
  className?: string
}) {
  return (
    <section aria-label={label} className={'panel ' + className}>
      <div className="panel-head">
        <h2>{title}</h2>
        {extra}
      </div>
      {children}
    </section>
  )
}

export function Empty({
  title,
  children,
  icon: Icon = Inbox,
}: {
  title: string
  children?: ReactNode
  icon?: LucideIcon
}) {
  return (
    <div className="empty">
      <Icon size={26} />
      <strong>{title}</strong>
      {children && <div>{children}</div>}
    </div>
  )
}

export function Pending() {
  return (
    <div role="status" className="flex items-center justify-center gap-2 p-8 text-slate-500">
      <LoaderCircle className="spin" size={18} />
      读取中…
    </div>
  )
}

export function Notice({ children }: { children: ReactNode }) {
  return (
    <div className="notice" role="alert">
      <AlertTriangle size={16} />
      <div>{children}</div>
    </div>
  )
}

export function DataState({
  query,
  empty,
  missing,
  children,
}: {
  query: { supported: boolean; error: Error | null; isPending: boolean }
  empty?: string
  missing?: string
  children: ReactNode
}) {
  if (!query.supported)
    return (
      <Empty title={missing ?? '此节点未提供该能力'} icon={Box}>
        <a href="#plugins">查看插件与绑定</a>
      </Empty>
    )
  if (query.error) return <Notice>{query.error.message}</Notice>
  if (query.isPending) return <Pending />
  if (empty) return <Empty title={empty} />
  return children
}

// Keep one set of controls and column names across breakpoints. Dashboard
// rows are ordinary tr/td elements. Arbitrary plugin tables can opt out.
function labelledRows(columns: string[], children: ReactNode) {
  return Children.map(children, (row) => {
    if (!isValidElement<{ children: ReactNode }>(row) || row.type !== 'tr') return row
    const cells = Children.toArray(row.props.children).map((cell, index) =>
      isValidElement<{ 'data-column'?: string }>(cell) && cell.type === 'td'
        ? cloneElement(cell, { 'data-column': columns[index] })
        : cell,
    )
    return cloneElement(row, {}, cells)
  })
}

export function Table({
  columns,
  children,
  compact = false,
}: {
  columns: string[]
  children: ReactNode
  compact?: boolean
}) {
  return (
    <div className={compact ? 'table-scroll' : 'table-scroll table-reflow'} tabIndex={0}>
      <table>
        <thead>
          <tr>
            {columns.map((column, index) => (
              <th key={index + column} scope="col">
                {column}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>{compact ? children : labelledRows(columns, children)}</tbody>
      </table>
    </div>
  )
}

export function Modal({
  title,
  detail,
  children,
  onClose,
  busy,
  className = '',
}: {
  title: string
  detail?: string
  children: ReactNode
  onClose: () => void
  busy?: boolean
  className?: string
}) {
  return (
    <Dialog.Root
      open
      onOpenChange={(open) => {
        if (!open && !busy) onClose()
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="backdrop" />
        <Dialog.Content
          className={'modal ' + className}
          {...(!detail ? { 'aria-describedby': undefined } : {})}
        >
          <header>
            <Dialog.Title>{title}</Dialog.Title>
            <Dialog.Close className="icon-btn" aria-label="关闭" disabled={busy}>
              <X size={18} />
            </Dialog.Close>
          </header>
          {detail && <Dialog.Description className="modal-detail">{detail}</Dialog.Description>}
          {children}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
