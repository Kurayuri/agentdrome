import { record, type Fields, type Schema } from './contracts'

const names: Record<string, string> = {
  inherit: '继承全局组合',
  workspace: '工作区目录',
  if_global_revision: '全局组合修订',
  global_revision: '全局组合修订',
  native_changes: '直接修改客户端',
  content: '正文',
  items: '配置条目',
  transport: '传输方式',
  bearer_token_env_var: '令牌环境变量名',
  env_vars: '允许的变量名',
  expect: '预演标识',
  receipt: '操作回执',
  safe: '允许应用',
  file: '目标文件',
  diff: '内容差异',
  preserved_bytes: '保留字节数',
  connection: '连接核实',
  references: '引用',
  enabled_apps: '已启用的应用',
  mapped: '本机映射',
  issues: '待解决问题',
  requires_review: '需要人工核对',
  reviewed: '已核对',
  rollback: '可回退的变更',
  review: '核对信息',
  local: '本机',
  caller: '调用方 ID',
  callers: '调用方',
  daily_budget: 'UTC 每日尝试次数',
  clock_skew: '时钟回退',
  group: '分组',
  tags: '标签',
  tag: '标签',
  ids: '所选标识',
  instance_id: '实例标识',
  args: '启动参数',
  project: '项目目录',
  project_revision: '目录标识',
  changes_default_login: '更改默认登录',
  changes_new_threads: '更改新线程路由',
  changes_desktop: '更改当前桌面',
  changes_managed_cli: '更改受管选择',
  system_keyring_may_be_shared: '可能共享系统钥匙串',
  verified: '身份已核实',
  policy: '建议策略',
  min_remaining: '最低剩余百分比',
  max_age_seconds: '样本时效（秒）',
  remaining_percent: '剩余百分比',
  recommended_account_id: '建议账号',
  candidates: '候选账号',
  automatic: '自动切换',
  global_switch: '全局切换',
  expires_at: '到期时间',
  expiry: '保留的授权期限',
  previous_expiry: '原到期时间',
  providers: '关联供应商',
  providers_available: '已读取供应商目录',
  actor: '操作节点',
  event: '变更类型',
  backup_id: '备份 ID',
  selection: '受管选择',
  config_revision: '配置版本',
  provider_revision: '供应商版本',
  model_id: '上游模型 ID',
  models: '模型数量',
  alias: '别名',
  failover: '故障转移',
  checked_at: '检查时间',
  latency_ms: '响应时间（毫秒）',
  endpoint: '目标地址',
  method: '请求方法',
  update_catalog: '更新本机目录',
  definition: '供应商定义',
  model_provider: '模型供应商',
  changed: '有变更',
  schema: '清单版本',
  insert: '将新增',
  inserted: '已新增',
  balance_method: '余额查询方式',
  targets: '配额目标',
  results: '逐项结果',
  target_id: '目标 ID',
  target_v2: '目标及绑定',
  provider_name: '供应商名称',
  account_name: '账号名称',
  account_ref: '账号引用',
  provider_ref: '供应商引用',
  login_status: '登录状态',
  pool_ref: '额度池',
  available: '可查询',
  plan: '套餐',
  retry_at: '下次可尝试时间',
  last_success_at: '上次成功',
  percent: '已用百分比',
  concurrency: '并发上限',
  staged: '已有暂存',
  recorded: '已入账',
  grants: '已授权调用',
  missing_grants: '未授权依赖',
  bindings: '共同变更的能力',
  migrates_data: '迁移现有数据',
  unbound: '解除绑定',
  data_retained: '保留数据',
  uninstalled: '卸载插件',
  account_revision: '账号版本',
  generation: '配置版本标识',
  adapter: '收发请求正文的协议插件',
  filters: '处理阶段授权',
  stage: '阶段',
  on_error: '失败处理',
  timeout_ms: '时限（毫秒）',
  routing: '路由设置',
  selector: '路由策略插件',
  weight: '权重',
  alternatives: '有序备选',
  allow_retry: '允许安全重试',
  route: '代理目标',
  digest: '内容摘要',
  assigned: '中心分配',
  key: '标识',
  before: '变更前',
  after: '变更后',
  error: '错误',
  observations: '观测记录',
  pending: '等待上报',
  batches: '批次',
  changes: '变更明细',
  eligible: '可尝试补价',
  skipped: '保留原值',
  repriced: '补价成功',
  next_offset: '下一页偏移量',
  unknown: '未知',
  new: '新增',
  unchanged: '保持原值',
  missing_history: '未覆盖的历史事件',
  native_matches: '已核实的本机记录',
  price_differences: '报价差异',
  higher_revisions: '较高的历史修订',
  comparison: '与当前账本核对',
  estimated_usd: '估算费用（美元）',
  conflicts: '冲突数',
  deferred: '已延后',
  records: '记录',
  has_more: '还有更多',
  dry_run: '仅试运行',
  tier: '服务档位',
  tier_source: '档位来源',
  channel: '数据来源',
  cache_read: '缓存读取',
  cache_write: '缓存写入',
  rates: '模型单价',
  previous: '变更前',
  next: '变更后',
  binding: '绑定',
  removed: '已删除',
  remove: '将删除',
  replace_secret: '更新密钥',
  quota: '采集配额',
  usage: '采集用量',
  usage_collector: '用量采集器',
  prompt_model_groups: '提示词 × 模型汇总条数',
  writes_ledger: '写入账本',
  queues_upload: '等待上报',
  interrupts_tasks: '中断任务',
  start_ticks: '启动时钟计数',
  network: '访问网络',
  inference: '模型请求',
  app: '应用',
  instance: '实例',
  id: '标识',
  target: '运行目标',
  version: '版本',
  name: '名称',
  status: '状态',
  node: '节点',
  nodes: '分配节点',
  api_key: 'API Key',
  kind: '类型',
  custody: '托管位置',
  account_id: '关联账号',
  base_url: '接口地址',
  provider_id: '供应商 ID',
  model: '模型',
  protocol: '协议',
  provider: '供应商',
  scope: '作用范围',
  revision: '版本',
  plugin: '插件',
  capability: '能力',
  at: '时间',
  permission: '权限',
  permissions: '权限',
  command: '命令',
  message: '信息',
  operation: '操作',
  effect: '影响',
  warnings: '提示',
  source: '来源',
  authenticated: '登录状态',
  mode: '模式',
  requests: '请求数',
  input: '输入',
  output: '输出',
  cost_usd: '费用（美元）',
  reset_at: '重置时间',
  remaining: '剩余',
  used: '已用',
  total: '总量',
  metrics: '配额',
  unit: '单位',
  enabled: '已启用',
  action: '操作',
  resource: '资源',
  from: '起始时间（秒）',
  to: '结束时间（秒）',
  limit: '数量',
  offset: '偏移量',
}

export const fieldName = (key: string, schema?: Schema) =>
  schema?.title || (Object.hasOwn(names, key) ? names[key] : key)
export const secret = (key: string, schema?: Schema) =>
  key !== 'replace_secret' &&
  Boolean(
    schema?.writeOnly ||
    schema?.format === 'password' ||
    /(?:password|passwd|api[_-]?key|secret|token|authorization|credentials?|private_key|passphrase)$/i.test(
      key,
    ),
  )

export const multiline = (key: string, field: Schema) =>
  field.type === 'string' && field.format === 'multiline' && !secret(key, field)

// Parse a single form submission. Secrets never enter React state, query keys,
// navigation URLs or the confirmation request.
export function readFields(schema: Schema, data: FormData): Fields {
  const input: Fields = Object.create(null)
  for (const [key, field] of Object.entries(schema.properties ?? {})) {
    const raw = data.get(key)
    const value = typeof raw === 'string' ? (multiline(key, field) ? raw : raw.trim()) : ''
    if (field.type === 'boolean') {
      input[key] = data.has(key)
    } else if (!value) {
      if (schema.required?.includes(key)) throw new Error('请填写' + fieldName(key, field))
      if (field.type === 'array' && field.items?.type === 'string') input[key] = []
      if (key === 'group' && data.has(key)) input[key] = ''
    } else if (field.type === 'number' || field.type === 'integer') {
      const n = Number(value)
      if (!Number.isFinite(n) || (field.type === 'integer' && !Number.isSafeInteger(n))) {
        throw new Error(fieldName(key, field) + '格式不正确')
      }
      input[key] = n
    } else if (field.type === 'array' && field.items?.type === 'string') {
      input[key] = data
        .getAll(key)
        .flatMap((item) => String(item).split(/[,，\n]/))
        .map((s) => s.trim())
        .filter(Boolean)
    } else if (field.type === 'array' || field.type === 'object') {
      let parsed: unknown
      try {
        parsed = JSON.parse(value)
      } catch {
        /* Surface a safe message below. */
      }
      if (field.type === 'array' ? !Array.isArray(parsed) : !record(parsed)) {
        throw new Error(
          fieldName(key, field) + '需要有效的 JSON ' + (field.type === 'array' ? '数组' : '对象'),
        )
      }
      input[key] = parsed
    } else input[key] = value
  }
  return input
}

// Result keys may occur inside rows or nested objects. Do not retain fields
// marked write-only in the input schema even if the plugin echoes them.
export function safeResult(value: unknown, input: Schema, output: Schema): unknown {
  const sensitive = new Set(
    Object.entries(input.properties ?? {})
      .filter(([name, field]) => secret(name, field))
      .map(([key]) => key),
  )
  function walk(value: unknown, schema?: Schema, depth = 0): unknown {
    if (depth > 8) return '…'
    if (Array.isArray(value)) return value.map((item) => walk(item, schema?.items, depth + 1))
    if (!record(value)) return value
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => {
        const field = schema?.properties?.[key]
        return [key, sensitive.has(key) || secret(key, field) ? '••••••' : walk(item, field, depth + 1)]
      }),
    )
  }
  return walk(value, output)
}
