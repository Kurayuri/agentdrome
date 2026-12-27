import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { Fingerprint } from 'lucide-react'
import { ApiError } from '../api'
import { record, type Fields } from '../contracts'
import { useIdentity } from '../identity/Identity'
import { Modal, Notice, Pending, time, translate } from '../ui'
import { useControl, type Action, type Operation } from './control'
import { packageChange, validPlan } from './plugins/packages-model'
import { retryPlan, states } from './plugins/diagnostics-model'
import { PageReview, pageReport, type PageTarget } from './PageReview'
import { extractImpact } from './plugins/impact-model'
import { GatewayReview, useReapproval } from './providers/Reapproval'

const LedgerReview = lazy(() => import('./ledger/LedgerReview').then(({ LedgerReview }) => ({ default: LedgerReview })))
const PackageReview = lazy(() => import('./plugins/packages-review').then(({ PackageReview }) => ({ default: PackageReview })))
const ImpactPreview = lazy(() => import('./plugins/impact'))

interface Receipt {
  operation: Operation
  result?: Fields
}

export interface Draft {
  action: Action
  operation: Operation
  review: Fields
  ticket: string
  done?: (result: Fields) => void
}

const names: Record<string, string> = {
  // Pricing
  window_start: '起始时间（含，Unix 秒）', window_end: '结束时间（不含，Unix 秒）', app_wide: '应用内所有实例',
  recorded_usd: '记录金额（美元）', requests: '请求数', unknown_requests: '未知金额请求数',
  unknown_token_requests: '未知用量请求数',
  active_implementation: '生效实现', selected: '所选来源', key: '费率键', input: '未缓存输入',
  output: '输出', cache_read: '缓存读取', cache_write: '缓存写入', unchanged: '未变更',
  source_plugin: '来源实现', target_plugin: '目标实现', target_version: '目标版本',
  same_implementation: '当前已绑定此实现', changes: '变更明细', changed: '改价', samples: '变动示例',
  aliases: '模型别名', patterns: '匹配规则', pattern: '匹配模式', provider_multipliers: '供应商倍率',
  tier_multipliers: '档位倍率', tier_multiplier: '档位倍率', provider_multiplier: '供应商倍率',
  filter: '计量筛选', channel: '通道', rule: '规则', quote: '报价依据', at: '时间', tier: '档位',
  scanned: '扫描', eligible: '可试算', repriced: '补齐金额', estimated_usd: '估算美元',
  cost_usd: '美元', unknown: '仍未知', unknown_reasons: '未知原因', skipped: '跳过',
  day: '日汇总', priced: '已计价', unmeasured: '未计量', limit: '每页条数', offset: '跳过条数',
  has_more: '还有更多', next_offset: '下一页起点', receipt: '核对摘要', sources: '来源清单',
  source_index: '来源序号', utc_offset_minutes: 'UTC 偏移分钟', mappings: '节点归属',
  inserted: '新增', updated: '更新', duplicates: '重复', conflicts: '冲突', verified: '核实',
  retired: '已退役', observations: '配额观测', observations_before: '原配额观测',
  excluded_before: '原排除记录', excluded: '排除记录', rows: '条数', outcomes: '合并结果',
  first_at: '首条时间', last_at: '末条时间', days: '日汇总数', type: '来源类型',
  // Handoff
  from: '当前实现', to: '目标实现', owner: '当前账号库', group: '整组能力',
  source_snapshot: '来源快照摘要', destination_snapshot: '目标原有快照摘要',
  source_summary: '来源摘要', destination_summary: '目标原有摘要',
  source_version: '来源版本', destination_version: '目标版本',
  source_executable: '来源程序摘要', destination_executable: '目标程序摘要',
  records: '来源记录数', destination_records: '目标原有记录数',
  overwrite_required: '覆盖目标数据', reauthorization_required: '需要重新授权',
  unavailable_after_switch: '切换后不可用', missing_grants: '未获授权的依赖',
  missing_required_grants: '缺少的必要授权', schema_compatible: '快照格式兼容',
  incompatible: '不兼容数据特性', plan_sha256: '交接计划 SHA-256',
  all_instances: '所有实例', source_stays_enabled: '来源保持启用',
  custody: '保管位置', assigned_nodes: '授权节点数', approved_upstream: '原核准上游',
  permitted: '允许补录', retains_assignments: '保留原分配', nodes: '授权节点', expiry: '授权有效期',
  unverified_routes: '供应商引用未核实，请在目标本机检查',
  before: '当前', after: '变更后', impact: '影响范围', recovery: '恢复方法',
  revision: '修订号', paused: '暂停', effective: '生效设置', saved: '已保存设置',
  configured: '已配置', overrides: '部署覆盖', seconds: '间隔（秒）', usage: '用量', quota: '联网配额',
  id: '标识', name: '名称', fingerprint: '证书指纹', peer: '对端', scopes: '委托权限',
  destination: '中心身份', hub: '中心', node: '节点', endpoint: '连接地址',
  expires_at: '有效期至', target: '目标', app: '应用', instance: '实例',
  requires_quota: '需要配额授权', action: '操作', status: '状态', plugin: '插件',
  permissions: '权限', version: '版本', title: '名称', description: '说明', reason: '原因',
  account_fingerprint: '账号指纹', workspace_fingerprint: '工作区指纹', observed_at: '上次核实',
  state: '状态', method: '方式', client: '客户端', workspace: '工作区',
  account: '账号', model: '模型', enabled: '启用', provider: '供应商', path: '位置',
  source: '来源', digest: '摘要', size: '字节数', dependencies: '依赖', executable: '客户端',
  sha256: 'SHA-256 摘要', scope: '作用范围', binding: '能力绑定', capability: '能力', allow: '允许',
  registry: '插件登记', requested: '申请', implementation: '实现', catalog: '目录', stages: '阶段',
  stage: '阶段', filters: '过滤器', generation: '代际', instance_id: '实例标识', global: '全局',
  protocol: '协议', base_url: '上游地址', provider_id: '供应商标识', provider_revision: '供应商修订',
  account_id: '账号标识', account_revision: '账号修订', update_catalog: '更新目录', caller: '调用方',
  daily_budget: '每日预算', concurrency: '并发上限', providers: '供应商', models: '模型', weight: '权重',
  alternatives: '备选', adapter: '适配器', selector: '选择器', routing: '路由方式', route: '路由',
  allow_retry: '允许重试', budget: '预算', process: '进程', authorization_scope: '授权范围',
  every: '最短间隔（秒）', network: '联网', model_requests: '允许模型请求', epoch: '计划修订',
  config: '计划', kind: '检查器', max_runs: '每日最多次数', cost_microusd: '单次预扣（微美元）',
  daily_microusd: '每日上限（微美元）', runs_today: '今日已用次数', reserved_microusd: '已预扣（微美元）',
  client_sha256: 'Codex 摘要', checker_sha256: '检测程序摘要', sample_at: '配额观测时间',
  service: '服务', mode: '运行模式', workspace_id: '工作目录', workspace_name: '工作目录名称',
  program: '程序', run_id: '进程标识', directory: '目录', pid: '进程号', exit_code: '退出码',
  warning: '提示', grants: '授权', added: '新增', removed: '移除', retained: '保留',
}

// Previews are already projected at the target. Never render credential fields
// even if a future handler incorrectly places one in the review object.
const privateField = /^(?:api_key|private_key|secret|password|authorization|cookie|credential|token|ticket|invite|code|body|prompt|content|access_token|refresh_token|raw)$/i

function Details({ value, depth = 0 }: { value: unknown; depth?: number }) {
  if (depth > 9) return <span>请缩小变更范围后重新核对</span>
  if (Array.isArray(value)) {
    if (!value.length) return <span>无</span>
    return <ul>{value.map((row, i) => <li key={i}><Details value={row} depth={depth + 1} /></li>)}</ul>
  }
  if (record(value)) {
    return (
      <dl>
        {Object.entries(value).map(([key, child]) => (
          <div key={key}>
            <dt>{Object.hasOwn(names, key) ? names[key] : translate(key)}</dt>
            <dd>{privateField.test(key) ? '已隐藏' :
              key === 'expires_at' && typeof child === 'number' ? time(child) :
                <Details value={child} depth={depth + 1} />}</dd>
          </div>
        ))}
      </dl>
    )
  }
  return <span>{value === null || value === '' ? '无' : translate(String(value))}</span>
}

export function managementError(failure: unknown) {
  if (!(failure instanceof ApiError)) return '操作未完成，请回读目标状态。'
  switch (failure.code) {
    case 'not_delegated': return '目标未授予管理权限。请在目标设备核对委托，旧版节点需先升级到 0.3。'
    case 'unsupported':
    case 'upgrade_required': return '当前节点不支持此操作，需要先升级到 0.3 或兼容版本。'
    case 'invalid_request': return '参数无效，请核对后重新预演。'
    case 'identity_mismatch': return '节点身份已变化，已停止操作。'
    case 'unavailable': return '目标组件不可用，请检查安装及授权状态。'
    case 'not_found': return '目标记录不存在或当前登录无权访问。'
    default: return failure.message
  }
}

export function Review({ draft, close, pageTarget }: {
  pageTarget?: PageTarget
  draft: Draft
  close: (message?: string, failure?: boolean) => void
}) {
  const { node, request, refresh } = useControl()
  const identity = useIdentity()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [expired, setExpired] = useState(false)
  const active = useRef(false)
  const { operation, ticket, action } = draft
  const bundle = packageChange(action.id)
  const plan = bundle && validPlan(draft.review, node.id, action.id) ? draft.review : undefined
  const retry = action.id === 'plugins.retry'
  const restart = retry && action.risk === 'privileged' && retryPlan(draft.review) ? draft.review : undefined
  const impact = extractImpact(action.id, draft.review, node.id, operation.scope)
  const gateway = action.id === 'providers.reapprove'
  const reapproval = useReapproval(draft)
  const page = action.id === 'plugins.page_write'
  const report = page && action.risk === 'privileged' && action.permission === action.id &&
    pageTarget?.entry.node === node.id ? pageReport(draft.review, pageTarget) : undefined
  const blocked = draft.review.safe === false || (page && !report) || (gateway && !reapproval) ||
    (bundle && !plan) || (retry && !restart) || !!impact.invalid
  const verify = !blocked && action.risk === 'privileged' && !identity.verified
  useEffect(() => {
    const timer = window.setTimeout(() => setExpired(true),
      Math.max(0, operation.expires_at * 1000 - Date.now()))
    return () => clearTimeout(timer)
  }, [operation.expires_at])

  async function send(type: 'cancel' | 'confirm') {
    if (active.current || identity.busy || operation.node !== node.id || (blocked && type === 'confirm')) return
    if (expired) return close('预演已过期，请重新预演。', true)
    active.current = true
    setBusy(true)
    setError('')
    let response: Receipt
    try {
      response = await request<Receipt>({ type, id: operation.id, ...(type === 'confirm' ? { ticket } : {}) })
      if (response.operation?.id !== operation.id || response.operation?.node !== node.id ||
          response.operation?.action !== action.id) throw new ApiError('操作回执不匹配。', 'identity_mismatch')
    } catch (failure) {
      // Do not replay a confirmation, including on failed reconnects. Keep
      // the durable operation ID visible so that the user can look it up.
      const uncertain = failure instanceof ApiError && ['network', 'outcome_unknown'].includes(failure.code)
      refresh()
      close((uncertain ? '结果未知，请在操作记录中回读。' : managementError(failure)) + ' 操作 ID ' + operation.id, true)
      return
    }
    const state = response.operation.state
    refresh()
    if (state === 'cancelled') return close('预演已取消，未执行变更。')
    if (state !== 'succeeded') {
      const text = state === 'running' ? '仍在执行' : state === 'unknown' ? '结果未知' :
        '操作未完成，' + translate(response.operation.error || state)
      return close(text + '。请核对操作记录 ' + operation.id, state !== 'running')
    }
    close(action.title + '已完成。')
    if (response.result) draft.done?.(response.result)
  }

  return (
    <Suspense fallback={<Pending />}>
      <Modal title="核对管理操作" className="management-review" busy={busy || identity.busy}
        onClose={() => void send('cancel')} detail={action.title + ' · ' + node.name}>
        <div className="modal-body">
          <div className="management-target">
            <strong>{node.name}</strong>
            <small>{node.id}</small>
            {action.app_scoped && <span>作用范围 · {operation.scope.app} 的全部实例</span>}
            <span>需要 {action.permission} · 有效至 {time(operation.expires_at, false)}</span>
          </div>
          <div className="management-changes">
            {action.id.startsWith('ledger.') ? <LedgerReview id={action.id} review={draft.review} /> :
              bundle ? plan ? <PackageReview report={plan} /> : <Notice>目录包预演不完整或目标不符。</Notice> :
              retry ? restart ? <section>
                <strong>重新启动脚本 {restart.id}</strong>
                <p>登记表第 {restart.generation} 代 · {states[restart.state]} · 已自动重试 {restart.attempts} 次</p>
                <small>将以目标服务账户重新加载仍获授权的组件。不会重发中断的调用。</small>
              </section> : <Notice>缺少可重试脚本的有效状态，请重新检查。</Notice> :
              page ? report && pageTarget ? <PageReview target={pageTarget} report={report} /> :
                <Notice>插件预演与当前页面目标或代际不符。</Notice> :
              gateway ? reapproval ? <GatewayReview plan={reapproval} /> :
                <Notice>目标、权限或原路由核准内容不匹配，请取消后重新核对。</Notice> :
              <Details value={impact.details} />}
            {impact.invalid && <Notice>影响报告与目标或操作范围不符，或格式不完整。</Notice>}
            {impact.missing && <Notice>目标未提供能力影响预览。请先核对依赖和现有绑定。</Notice>}
            {impact.report && <ImpactPreview report={impact.report} />}
          </div>
          {blocked && <Notice>目标检查未通过，无法执行。请查看差异并取消本次预演。</Notice>}
          {verify && !expired && <Notice>此操作需要管理员再次验证身份。验证后仍需确认执行。</Notice>}
          {(error || expired) && <Notice>{expired ? '预演已过期，未执行变更。' : error}</Notice>}
          <small>操作 ID {operation.id}</small>
        </div>
        <footer>
          <button className="btn" disabled={busy || identity.busy} onClick={() => void send('cancel')}>取消预演</button>
          {verify && !expired && (
            <button className="btn" onClick={() => {
              setError('')
              void identity.reauthenticate().catch(() => setError('验证未完成，请重试或取消预演。'))
            }} disabled={identity.busy}><Fingerprint size={16} />再次验证</button>
          )}
          <button className="btn primary" disabled={blocked || verify || busy || expired || identity.busy}
            onClick={() => void send('confirm')}>{busy ? '正在核对…' : '确认执行'}</button>
        </footer>
      </Modal>
    </Suspense>
  )
}
