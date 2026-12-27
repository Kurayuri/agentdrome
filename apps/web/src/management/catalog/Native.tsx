import { useState } from 'react'
import { Notice, Pending, Table, time } from '../../ui'
import { Gate, Target, useAccess, useReport, type App } from './shared'

type Runtime = {
  status: 'running' | 'stopped' | 'unhealthy' | 'unavailable' | 'unknown'
  pid?: number
  start_ticks?: number
  version?: string
}
const states = { running: '运行中', stopped: '已停止', unavailable: '未安装或不可用', unknown: '无法核实', unhealthy: '进程异常' }
const flagNames = new Set(['auth_elicitation','api_key_model_discovery','code_mode_host','mcp_oauth_refresh_coordination'])
interface Diagnostic {
  features?: { name: string; config?: boolean; daemon?: boolean; status: 'match' | 'mismatch' | 'missing' }[]
  config_revision?: string
  runtime_revision?: string
  daemon_version?: string
  runtime?: { state: Runtime['status']; installed_version?: string; running_version?: string; started_at?: number }
  storage?: { file_slot?: string; config_adc?: boolean; files?: Record<string, { present?: boolean; changed_after_start?: boolean }> }
  warnings: string[]
}
type Program = { version: string; sha256: string; source: string }
interface Selection {
  selected?: Program
  previous?: Program
  candidate?: { version: string; arch: string; size: number; crc32c: string }
  rollback_available: boolean
  integrity: 'verified' | 'changed' | 'missing' | 'untracked'
}
const integrity = { verified: '摘要已核实', changed: '已选程序发生变化', missing: '未安装', untracked: '仅本机基线' }
const warnings: Record<string, string> = {
  daemon_unavailable: '无法连接已运行的服务', cli_unavailable: '未找到 Codex CLI',
  daemon_features_unavailable: '不能核实运行中的共享开关', config_features_unavailable: '无法读取 CLI 有效配置',
  invalid_home: '默认目录无效', install_unverified: '无法核实安装', runtime_unverified: '运行进程身份未确认',
  stale_discovery: '发现记录与进程不符', runtime_start_unknown: '启动时间未知', runtime_version_unknown: '运行版本未知',
  selected_install_differs: '运行版本与下次启动的选择不同', reported_version_differs: '上报的版本与实际运行版本不同',
  storage_changed_after_start: '启动后文件槽位已变更', policy_changed_after_start: '启动后存储策略已变更',
  auth_config_unknown: '无法核实本地 ADC 设置', both_file_slots_present: '两个文件槽位均有记录',
  inactive_file_slot_only: '仅非活动文件槽位有记录', file_slot_unknown: '无法安全检查文件槽位',
}
const flag = (state?: boolean) => state === true ? '开启' : state === false ? '关闭' : '未知'
const version = (value?: string) => value && /^\d+\.\d+\.\d+(-prerelease)?$/.test(value) ? value : '未知'

function Diagnostics({ app }: { app: App }) {
  const { preview, allowed } = useAccess(app)
  const [show, check] = useState(false)
  const result = useReport<Diagnostic>(app, 'native.diagnostics', {}, show)
  const data = result?.data
  const { runtime, storage } = data ?? {}
  return <section className="panel grid gap-3 p-4" aria-label="原生诊断">
    <h2>默认实例诊断</h2>
    <p>只核实本机共享开关或存储标记，不启动进程、不读取密钥内容、不刷新登录。</p>
    <div><button className="btn" onClick={() => check(!show)}>{show ? '收起诊断' : '检查共享配置'}</button></div>
    {show && (result?.failed ? <Notice>诊断未完成，请检查适配器。</Notice> : !data ? <Pending /> : <>
      {app === 'codex' && data.features && <>
        <small>服务版本 {version(data.daemon_version)}。仅对齐空闲服务的一项开关，会影响所有共享该服务的客户端。</small>
        <Table columns={['共享开关', '本机配置', '进程', '核对结果']}>
          {data.features.filter(row => flagNames.has(row.name)).map(row => <tr key={row.name}>
            <td className="break-all">{row.name}</td><td>{flag(row.config)}</td><td>{flag(row.daemon)}</td>
            <td>{row.status === 'match' ? '一致' : row.status === 'missing' ? '缺失' :
              <button className="btn small" aria-label={'预演对齐 ' + row.name}
                disabled={!allowed('native.align') || !data.config_revision || !data.runtime_revision}
                onClick={() => void preview('native.align', { app, name: row.name,
                  config_revision: data.config_revision, runtime_revision: data.runtime_revision })}>预演对齐</button>}</td>
          </tr>)}
        </Table>
      </>}
      {app === 'agy' && runtime && storage && <>
        <p>SSH Hub · {states[runtime.state] ?? '未知'} · 运行版本 {version(runtime.running_version)}
          {runtime.started_at && ' · 启动于 ' + time(runtime.started_at)}</p>
        <small>安装版本 {version(runtime.installed_version)} · ADC {flag(storage.config_adc)}。未检查系统密钥环。</small>
        {['unified', 'legacy'].map(name => <div key={name}>
          {name === 'unified' ? '统一槽位' : '旧版槽位'}{storage.file_slot === name ? '（已选择）' : ''}
          · {storage.files?.[name]?.present === true ? '有文件' : storage.files?.[name]?.present === false ? '无文件' : '未知'}
          {storage.files?.[name]?.changed_after_start && ' · 启动后有变化'}
        </div>)}
      </>}
      {data.warnings.filter(key => Object.hasOwn(warnings, key)).map(key => <small key={key}>{warnings[key]}</small>)}
    </>)}
  </section>
}

function Versions() {
  const app = 'agy'
  const { preview, allowed } = useAccess(app)
  const [show, check] = useState(false)
  const result = useReport<Selection>(app, 'native.hub_verify', {}, show)
  const data = result?.data
  return <section className="panel grid gap-3 p-4" aria-label="SSH Hub 版本">
    <h2>SSH Hub 版本</h2>
    <div><button className="btn" onClick={() => check(!show)}>{show ? '收起安装信息' : '核验本机安装'}</button></div>
    {show && (result?.failed ? <Notice>无法核实本机启动选择。</Notice> : !data ? <Pending /> : <>
      <strong>下次启动 · {version(data.selected?.version)} · {integrity[data.integrity]}</strong>
      {data.selected && <small className="mono">SHA-256 · {data.selected.sha256}</small>}
      {data.previous && <small>上一版本 {version(data.previous.version)}</small>}
      {data.candidate && <small>稳定版候选 {version(data.candidate.version)} · {data.candidate.arch} · {data.candidate.size} 字节</small>}
      <p>联网检查仅缓存官方发布源中的稳定版资料。安装将重新核实发行包，厂商未提供签名。安装或回退只改变下次启动选择，不重启运行中的进程。</p>
      <div className="flex flex-wrap gap-2">
        <button className="btn" disabled={!allowed('native.hub_check')}
          onClick={() => void preview('native.hub_check', { app })}>预演联网检查</button>
        <button className="btn" disabled={!data.candidate || !allowed('native.hub_install') || !allowed('native.hub_check')}
          onClick={() => void preview('native.hub_install', { app })}>预演安装稳定版</button>
        <button className="btn" disabled={!data.rollback_available || !allowed('native.hub_rollback')}
          onClick={() => void preview('native.hub_rollback', { app })}>预演回退版本</button>
      </div>
    </>)}
  </section>
}

function Process({ app, instance }: { app: App; instance: string }) {
  const { preview, allowed } = useAccess(app)
  const result = useReport<Runtime>(app, 'native.status', { instance })
  const item = result?.data
  if (!allowed('native.status', instance)) return <Notice>目标未委托此原生实例的状态读取。</Notice>
  if (result?.failed) return <Notice>无法核实原生进程。请确认目标平台和适配器支持此实例。</Notice>
  if (!item) return <Pending />
  const running = item.status === 'running' || item.status === 'unhealthy' && !!item.pid
  return <>
    <article className="panel grid gap-3 p-4" aria-label="原生进程">
      <strong>{states[item.status]} · 版本 {version(item.version)}</strong>
      {item.pid && <small>PID {item.pid} · 启动时钟 {item.start_ticks}</small>}
      <p>这里操作用户的原生客户端。启动将沿用它的登录与配置，停止或重启可能中断其他窗口的任务。</p>
      <div className="flex flex-wrap gap-2">
        <button className="btn" disabled={!allowed('native.start', instance) || item.status !== 'stopped'}
          onClick={() => void preview('native.start', { app, instance })}>预演启动</button>
        <button className="btn" disabled={!allowed('native.restart', instance) || !running}
          onClick={() => void preview('native.restart', { app, instance })}>预演重启</button>
        <button className="btn" disabled={!allowed('native.stop', instance) || !running}
          onClick={() => void preview('native.stop', { app, instance })}>预演停止</button>
      </div>
    </article>
    {instance === 'default' && allowed('native.diagnostics') && <Diagnostics app={app} />}
    {instance === 'default' && app === 'agy' && allowed('native.hub_verify') && <Versions />}
  </>
}

export function Native() {
  const [app, choose] = useState<App>('codex')
  const [instance, select] = useState('default')
  const { node } = useAccess(app)
  return <section className="grid min-w-0 gap-4" aria-label="原生客户端">
    <Target app={app} choose={choose} />
    <label className="field">原生目标<select value={instance} onChange={e => select(e.target.value)}>
      <option value="default">{app === 'agy' ? '默认 SSH Hub' : '默认 Codex daemon'}</option>
      <option value="desktop">桌面客户端</option>
    </select></label>
    <Gate><Process key={[node.id, app, instance].join(':')} app={app} instance={instance} /></Gate>
  </section>
}
