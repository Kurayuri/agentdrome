import { useState } from 'react'
import { Notice } from '../../ui'
import { useAccess } from '../useAccess'
import { useIdentity } from '../../identity/Identity'
import { managementError } from '../review'
import { validImpact } from '../plugins/impact-model'
import ImpactPreview from '../plugins/impact'
import { keyOf, type Receipt, type Snapshot, type Store } from './model'

const counters: Record<string, string> = {
  accounts: '账号', native: '原生登录', api_keys: 'API 账号', ready: '可用密钥',
  reauthorize: '需重新授权', retired: '已停用', assignments: '分配历史', grants: '设备授权',
  providers: '供应商', assigned: '来自分配', account_refs: '账号引用', history: '历史修订',
  active: '当前选择', backups: '备份', instances: '实例', source_bindings: '会话来源',
  references_valid: '引用有效', credentials_copied: '复制凭据', client_files_moved: '移动客户端文件',
  manual_rates: '手工价格', aliases: '别名', provider_factors: '供应商倍率',
  tier_factors: '分层倍率', patterns: '匹配规则', uses_directory: '使用价格目录',
  lanes: '通道', usage_progress: '用量进度', checkpoints: '检查点', scan_progress: '扫描进度',
  delivery_issues: '投递问题', quota_backoff: '配额重试', outbox: '待发送',
  quarantine: '已隔离', inbox: '收件箱', blocked_v2: '已阻塞', sequences: '序列',
}

function count(value?: number | boolean) {
  return value === undefined ? '—' : typeof value === 'boolean' ? value ? '是' : '否' : value.toLocaleString()
}

function Summary({ data }: { data: Snapshot }) {
  const before = data.source_summary
  const after = data.destination_summary
  const keys = Array.from(new Set([...Object.keys(before), ...Object.keys(after)]))
  return (
    <div className="grid min-w-0 gap-3">
      <table aria-label="快照差异" className="w-full table-fixed text-left">
        <thead><tr><th>核对项目</th><th>来源 · {data.from}</th><th>目标原有 · {data.to}</th></tr></thead>
        <tbody>
          <tr><th scope="row">记录总数</th><td>{count(data.records)}</td><td>{count(data.destination_records)}</td></tr>
          {keys.map(key => <tr key={key} className={before[key] === after[key] ? '' : 'bg-indigo-50'}>
            <th scope="row">{counters[key] || key}</th><td>{count(before[key])}</td><td>{count(after[key])}</td>
          </tr>)}
          <tr><th scope="row">快照摘要</th>
            <td><code>{data.source_snapshot}</code></td><td><code>{data.destination_snapshot}</code></td>
          </tr>
        </tbody>
      </table>
      <p>切换后来源插件{data.source_stays_enabled ? '保持启用' : '停用'}，原有数据保留。回切时会重新迁移当前数据。</p>
      {!!data.unavailable_after_switch.length && <Notice>目标缺少以下能力，切换后将不可用。{data.unavailable_after_switch.join('、')}</Notice>}
      {!!data.missing_grants.length && <p>目标仍未获准使用 {data.missing_grants.join('、')}。</p>}
      {!!data.missing_required_grants.length && <Notice>请先在插件与套件中单独核准 {data.missing_required_grants.join('、')}。</Notice>}
      {!data.schema_compatible && <Notice>目标不支持当前快照格式。</Notice>}
      {!!data.incompatible.length && <Notice>目标无法保留以下数据特性。{data.incompatible.join('、')}</Notice>}
      <details><summary>查看计划摘要及整组能力</summary>
        <code>{data.plan_sha256}</code><p>{data.group.join('、')}</p>
      </details>
    </div>
  )
}

export function Comparison({ store, target, done }: {
  store: Store; target: string; done: (result: Receipt) => void
}) {
  const { query, preview, allowed, node } = useAccess(store.app ?? '')
  const identity = useIdentity()
  const [data, setData] = useState<Snapshot>()
  const [overwrite, setOverwrite] = useState(false)
  const [reenter, setReenter] = useState(false)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const selection = { from: store.source?.id, to: target }
  const action = 'handoff.' + store.id
  const inspect = 'handoff.inspect.' + store.id
  if (!allowed(inspect)) return <Notice>目标未委托此类状态交接。</Notice>
  async function compare() {
    setData(undefined)
    setOverwrite(false)
    setReenter(false)
    setBusy(true)
    setError('')
    try {
      if (!identity.verified) await identity.reauthenticate()
      const report = await query<Snapshot>(inspect, { ...selection, app: store.app })
      setData(report)
    } catch (failure) {
      setError(managementError(failure))
    } finally {
      setBusy(false)
    }
  }
  const impact = validImpact(data?.impact, node.id, store.app ? { app: store.app } : undefined) ? data?.impact : undefined
  const invalid = data?.impact !== undefined && !impact
  const ready = data && !invalid && data.schema_compatible && !data.incompatible.length && !data.missing_required_grants.length &&
    (!data.overwrite_required || overwrite) && (!data.reauthorization_required || reenter)
  return <>
    <button className="btn justify-self-start" disabled={busy || identity.busy} onClick={() => void compare()}>
      {busy ? '正在核对快照…' : data ? '重新核对快照' : '核对快照'}
    </button>
    {error && <Notice>{error} 请核对插件兼容性、依赖授权与当前绑定。</Notice>}
    {data && !identity.verified && <Notice>请重新核对快照并再次验证身份。</Notice>}
    {data && identity.verified && <>
      <Summary data={data} />
      {impact && <ImpactPreview report={impact} />}
      {invalid && <Notice>影响报告与当前目标或应用不符，或格式不完整。请重新核对。</Notice>}
      {data.impact === undefined && <Notice>目标未提供能力影响预览。请先核对相关依赖与绑定。</Notice>}
      {data.overwrite_required && <label>
        <input type="checkbox" checked={overwrite} onChange={e => setOverwrite(e.target.checked)} />
        我已备份并同意替换目标的 {data.destination_records} 条记录。即使回读失败，目标数据也可能已被替换。
      </label>}
      {data.reauthorization_required && <label>
        <input type="checkbox" checked={reenter} onChange={e => setReenter(e.target.checked)} />
        我理解目标密钥会被清除。API 账号将暂停，切换和回切后都需逐项重新授权。
      </label>}
      <button className="btn primary justify-self-start" disabled={!ready || !allowed(action)} onClick={() =>
        void preview(action, { app: store.app, selection, reviewed: data.plan_sha256, overwrite, reauthorize: reenter }, result => {
          if (result.readback_verified === true && result.active_owner === target &&
            result.plan_sha256 === data.plan_sha256 && result.verified_records === data.records)
            done({ ...data, store: keyOf(store), active_owner: target, verified_records: data.records, readback_verified: true })
        })}>预演切换</button>
    </>}
  </>
}
