import { record, type Fields, type Schema } from './contracts'

const names: Record<string, string> = {
  grants: '已授权调用',
  missing_grants: '未授权依赖',
  bindings: '共同变更的能力',
  migrates_data: '迁移现有数据',
  unbound: '解除绑定',
  data_retained: '保留数据',
  uninstalled: '卸载插件',
  account_revision: '账号版本',
  assigned: '中心分配',
  key: '标识',
  before: '变更前',
  after: '变更后',
  error: '错误',
  observations: '观测记录',
  pending: '等待上报',
  batches: '批次',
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

// Parse a single form submission. Secrets never enter React state, query keys,
// navigation URLs or the confirmation request.
export function readFields(schema: Schema, data: FormData): Fields {
  const input: Fields = Object.create(null)
  for (const [key, field] of Object.entries(schema.properties ?? {})) {
    const raw = data.get(key)
    const value = typeof raw === 'string' ? raw.trim() : ''
    if (field.type === 'boolean') {
      input[key] = data.has(key)
    } else if (!value) {
      if (schema.required?.includes(key)) throw new Error('请填写' + fieldName(key, field))
      if (field.type === 'array' && field.items?.type === 'string') input[key] = []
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
