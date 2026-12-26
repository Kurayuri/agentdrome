import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ScanLine } from 'lucide-react'
import { appName, findAction, record, type Action, type Fields } from './contracts'
import { useDashboard } from './dashboard'
import { Badge, Modal, Notice, Pending, Table } from './ui'
import './native-diagnostics.css'

const notes: Record<string, string> = {
  daemon_unavailable: '未能连接运行中的本机 daemon。检查不会启动它。',
  cli_unavailable: '未找到配置的 Codex CLI。',
  invalid_home: '默认配置目录需要使用绝对路径。',
  config_features_unavailable: '本机 CLI 未返回有效的共享开关。',
  daemon_features_unavailable: '运行中的 daemon 未返回完整、可用的特性列表。',
  install_unverified: '无法验证本机 Hub 安装。',
  runtime_unverified: '当前进程与发现记录不匹配，无法核实实际运行版本。',
  stale_discovery: '发现记录仍在，但已找不到对应的运行进程。',
  runtime_start_unknown: '无法确认运行进程启动时间。',
  runtime_version_unknown: '无法核实运行进程的版本。',
  reported_version_differs: '发现记录上报版本与实际运行目录的版本不同。',
  selected_install_differs: '当前运行程序与下次启动会选择的安装不同。',
  file_slot_unknown: '一个或多个文件标记无法安全检查。',
  inactive_file_slot_only: '仅在未选中的文件槽位发现记录。',
  both_file_slots_present: '两个文件槽位均有记录，实际登录需在客户端确认。',
  storage_changed_after_start: '启动后文件槽位发生变化，当前进程可能仍沿用之前的状态。',
  policy_changed_after_start: '启动后存储标记或策略配置发生变化，请核对客户端状态。',
  auth_config_unknown: '无法核实本地 ADC 设置。',
}
const flags = [
  'api_key_model_discovery',
  'auth_elicitation',
  'code_mode_host',
  'mcp_oauth_refresh_coordination',
]
const statuses: Record<string, string> = {
  ok: '检查完成',
  unknown: '部分信息未知',
  drift: '发现差异',
  unavailable: '无法检查',
}
const yes = (value: unknown, on = '是', off = '否') => (value === true ? on : value === false ? off : '未知')
const date = (value: unknown) =>
  typeof value === 'number' ? new Date(value * 1000).toLocaleString('zh-CN', { hour12: false }) : '—'
const version = (value: unknown) =>
  typeof value === 'string' && /^\d+\.\d+\.\d+(-prerelease)?$/.test(value) ? value : '—'

function Features({ report }: { report: Fields }) {
  const rows = Array.isArray(report.features) ? report.features.filter(record) : []
  return (
    <>
      <small>比较本机默认用户环境下的 CLI 与已运行的 daemon。项目目录和单次命令的参数可能改变结果。</small>
      <Table columns={['共享开关', '本机配置', '运行状态', '检查结果']}>
        {flags.map((name) => {
          const row = rows.find((row) => row.name === name)
          return (
            <tr key={name}>
              <td className="mono wrap">{name}</td>
              <td>{yes(row?.config, '开', '关')}</td>
              <td>{yes(row?.daemon, '开', '关')}</td>
              <td>{row?.status === 'match' ? '一致' : row?.status === 'mismatch' ? '不同' : '缺失'}</td>
            </tr>
          )
        })}
      </Table>
    </>
  )
}

function Slots({ report }: { report: Fields }) {
  if (!record(report.runtime) || !record(report.storage)) return <Notice>缺少可核实的运行信息。</Notice>
  const runtime = report.runtime
  const storage = report.storage
  const files = record(storage.files) ? storage.files : {}
  const state = ['running', 'stopped', 'unavailable'].find((s) => s === runtime.state) ?? 'unknown'
  const selected = ['unified', 'legacy'].find((s) => s === storage.file_slot)
  const keyring = record(storage.keyring_unavailable_marker)
    ? storage.keyring_unavailable_marker.present
    : null
  return (
    <>
      <dl className="facts">
        <div>
          <dt>SSH Hub 进程</dt>
          <dd>
            <Badge status={state} />
          </dd>
        </div>
        <div>
          <dt>启动时间</dt>
          <dd>{date(runtime.started_at)}</dd>
        </div>
        <div>
          <dt>运行目录版本</dt>
          <dd>{version(runtime.running_version)}</dd>
        </div>
        <div>
          <dt>已安装 · 下次启动</dt>
          <dd>{version(runtime.installed_version)}</dd>
        </div>
        <div>
          <dt>发现记录版本</dt>
          <dd>{version(runtime.reported_version)}</dd>
        </div>
        <div>
          <dt>配置启用 ADC</dt>
          <dd>{yes(storage.config_adc)}</dd>
        </div>
      </dl>
      <Table columns={['文件槽位', '文件状态', '最近修改', '启动后修改']}>
        {['unified', 'legacy'].map((key) => {
          const item = files[key]
          const value = record(item) ? item : {}
          return (
            <tr key={key}>
              <td>
                {key}
                {selected === key ? ' · 文件模式选中' : ''}
              </td>
              <td>{yes(value.present, '存在', '未发现')}</td>
              <td className="wrap">{date(value.modified_at)}</td>
              <td>{value.present !== true || state !== 'running' ? '—' : yes(value.changed_after_start)}</td>
            </tr>
          )
        })}
      </Table>
      <small>
        钥匙串不可用标记{yes(keyring, '已设置', '未设置')}
        。未读取登录文件内容或访问钥匙串。实际存储方式、当前登录和身份仍需在客户端核实。
      </small>
    </>
  )
}

function Report({ action, close }: { action: Action; close: () => void }) {
  const { api, local } = useDashboard()
  const query = useQuery({
    queryKey: ['native-diagnostics', local.id, action.plugin, action.app],
    queryFn: ({ signal }) => api.read<Fields>(local.id, action, {}, signal),
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  })
  const report = query.data
  const valid =
    report?.app === action.app &&
    report.instance === 'default' &&
    typeof report.status === 'string' &&
    Object.hasOwn(statuses, report.status)
  return (
    <Modal
      className="native-check"
      title={appName(action.app) + ' · 原生诊断'}
      detail={local.name + ' · 默认实例 · 只读检查'}
      onClose={close}
    >
      <div className="modal-body">
        {query.isPending ? (
          <Pending />
        ) : query.error || !valid ? (
          <Notice>未取得有效的本机诊断结果。请检查插件状态后重试。</Notice>
        ) : (
          <>
            <strong>{statuses[String(report.status)]}</strong>
            {action.app === 'codex' ? <Features report={report} /> : <Slots report={report} />}
            {Array.isArray(report.warnings) &&
              report.warnings.map((code, i) =>
                typeof code === 'string' && Object.hasOwn(notes, code) ? (
                  <Notice key={i}>{notes[code]}</Notice>
                ) : null,
              )}
          </>
        )}
      </div>
      <footer>
        <button className="btn" onClick={close}>
          关闭窗口
        </button>
        <button className="btn primary" disabled={query.isFetching} onClick={() => void query.refetch()}>
          重新检查
        </button>
      </footer>
    </Modal>
  )
}

export function NativeDiagnostics({ app }: { app: string }) {
  const { local, snapshot, actions } = useDashboard()
  const [open, setOpen] = useState(false)
  const action = findAction(actions, 'runtime.diagnostics', app)
  if (
    !local.online ||
    snapshot.node.id !== local.id ||
    !['codex', 'agy'].includes(app) ||
    action?.app !== app ||
    action.capability.effect !== 'read' ||
    action.capability.visibility !== 'local'
  )
    return null
  return (
    <>
      <button className="link self-start" onClick={() => setOpen(true)}>
        <ScanLine size={16} />
        {app === 'codex' ? '检查共享配置' : '检查 Hub 与文件槽位'}
      </button>
      {open && <Report key={action.plugin} action={action} close={() => setOpen(false)} />}
    </>
  )
}
